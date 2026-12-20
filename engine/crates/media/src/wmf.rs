//! Safe Rust wrapper around the Windows Media Foundation native decoder.

#[cfg(windows)]
use std::ffi::{OsStr, c_void};
use std::marker::PhantomData;
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
#[cfg(windows)]
use std::ptr::{self, NonNull};

#[cfg(windows)]
use crate::error;
use crate::error::{Error, ErrorKind, Result};
#[cfg(windows)]
use crate::ffi;

/// Maximum decoded video frame width accepted from untrusted media (4K).
pub const MAX_VIDEO_WIDTH: u32 = 4096;

/// Maximum decoded video frame height accepted from untrusted media (4K).
pub const MAX_VIDEO_HEIGHT: u32 = 4096;

/// Maximum in-memory media buffer accepted by [`MediaDecoder::open_bytes`] (64 MiB).
/// Larger media should be streamed from a local file via [`MediaDecoder::open_file`].
pub const MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;

/// Maximum interleaved `f32` samples accepted in a single decoded audio chunk.
pub const MAX_AUDIO_CHUNK_SAMPLES: usize = 4 * 1024 * 1024;

/// Options controlling how in-memory media is opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenOptions<'a> {
    /// Optional MIME content type hint (e.g. `"audio/wav"`, `"video/x-msvideo"`, `"video/mp4"`).
    pub mime_hint: Option<&'a str>,
    /// Optional filename/extension hint (e.g. `"memory.wav"`, `"memory.avi"`, `"memory.mp4"`).
    /// When omitted, a matching hint is derived from `mime_hint` or magic-byte sniffing.
    pub origin_name: Option<&'a str>,
    /// Upper bound on accepted input slice length in bytes (clamped to [`MAX_INPUT_BYTES`]).
    pub max_input_bytes: usize,
}

impl Default for OpenOptions<'_> {
    fn default() -> Self {
        Self {
            mime_hint: None,
            origin_name: None,
            max_input_bytes: MAX_INPUT_BYTES,
        }
    }
}

/// Stream metadata extracted by probing an opened media container.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaProbe {
    /// Container duration in seconds (`0.0` if unknown / live).
    pub duration_secs: f64,
    /// True if a decodable video stream is present.
    pub has_video: bool,
    /// True if a decodable audio stream is present.
    pub has_audio: bool,
    /// Video display width in pixels (`0` if no video stream).
    pub video_width: u32,
    /// Video display height in pixels (`0` if no video stream).
    pub video_height: u32,
    /// Video frame rate in frames per second (`0.0` if unavailable).
    pub fps: f64,
    /// Audio channel count (`0` if no audio stream).
    pub audio_channels: u32,
    /// Audio sample rate in Hz (`0` if no audio stream).
    pub audio_sample_rate: u32,
    /// Native audio bit depth (or decoded bit depth if native is compressed).
    pub audio_bits_per_sample: u32,
    /// True if the underlying media source supports seeking.
    pub seekable: bool,
}

/// One decoded top-down RGBA8 video frame.
#[derive(Clone, Debug, PartialEq)]
pub struct VideoFrame {
    /// Width in pixels (`1..=MAX_VIDEO_WIDTH`).
    pub width: u32,
    /// Height in pixels (`1..=MAX_VIDEO_HEIGHT`).
    pub height: u32,
    /// Presentation timestamp in seconds.
    pub pts_secs: f64,
    /// Frame duration in seconds (`0.0` if unknown).
    pub duration_secs: f64,
    /// Tightly packed top-down RGBA8 pixels (`width * height * 4` bytes, alpha `0xFF`).
    pub rgba: Vec<u8>,
}

impl VideoFrame {
    /// Byte stride of one pixel row (`width * 4`).
    pub const fn stride(&self) -> usize {
        self.width as usize * 4
    }

    /// Reads the RGBA pixel at `(x, y)` in top-down coordinates, or `None` if out of bounds.
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = (y as usize)
            .checked_mul(self.width as usize)?
            .checked_add(x as usize)?
            .checked_mul(4)?;
        let slice = self.rgba.get(idx..idx + 4)?;
        Some([slice[0], slice[1], slice[2], slice[3]])
    }
}

/// One decoded chunk of interleaved 32-bit IEEE float PCM audio.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioChunk {
    /// Presentation timestamp in seconds.
    pub pts_secs: f64,
    /// Chunk duration in seconds.
    pub duration_secs: f64,
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Number of interleaved channels.
    pub channels: u32,
    /// Interleaved `f32` PCM samples nominally in `[-1.0, 1.0]`.
    pub samples: Vec<f32>,
}

impl AudioChunk {
    /// Number of sample frames (`samples.len() / channels`).
    pub fn frame_count(&self) -> usize {
        if self.channels == 0 {
            0
        } else {
            self.samples.len() / self.channels as usize
        }
    }
}

/// Safe RAII handle to a native media decoder.
///
/// On Windows this wraps a Windows Media Foundation `IMFSourceReader`. On
/// Linux and macOS this uses a built-in pure-Rust RIFF/WAVE PCM and
/// uncompressed RGB AVI decoder.
///
/// Not `Send` or `Sync`: each decoder belongs to the thread that created it.
pub struct MediaDecoder {
    #[cfg(windows)]
    raw: NonNull<ffi::FmDecoder>,
    #[cfg(unix)]
    backend: UnixDecoderBackend,
    probe: MediaProbe,
    _not_send_sync: PhantomData<*mut ()>,
}

impl std::fmt::Debug for MediaDecoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaDecoder")
            .field("probe", &self.probe)
            .finish()
    }
}

impl MediaDecoder {
    /// Opens an in-memory media buffer using Windows Media Foundation without
    /// touching the disk.
    ///
    /// Pass `mime_hint` (for example `Some("audio/wav")`, `Some("video/x-msvideo")`,
    /// or `Some("video/mp4")`) whenever known; when omitted, container magic bytes
    /// are sniffed to supply WMF Source Resolver hints.
    pub fn open_bytes(bytes: &[u8], mime_hint: Option<&str>) -> Result<Self> {
        let options = OpenOptions {
            mime_hint,
            ..OpenOptions::default()
        };
        Self::open_bytes_with_options(bytes, &options)
    }

    /// Opens an in-memory media buffer with explicit MIME, filename, and size-cap
    /// options.
    #[cfg(windows)]
    pub fn open_bytes_with_options(bytes: &[u8], options: &OpenOptions<'_>) -> Result<Self> {
        if bytes.is_empty() {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }
        let limit = options.max_input_bytes.min(MAX_INPUT_BYTES);
        if bytes.len() > limit {
            return Err(Error::new(ErrorKind::TooLarge));
        }

        let (resolved_mime, resolved_origin) =
            resolve_hints(bytes, options.mime_hint, options.origin_name);

        let mime_wide = match resolved_mime {
            Some(s) => Some(encode_utf16_nul(s)?),
            None => None,
        };
        let origin_wide = match resolved_origin {
            Some(s) => Some(encode_utf16_nul(s)?),
            None => None,
        };

        let mut raw: *mut ffi::FmDecoder = ptr::null_mut();
        // SAFETY: `bytes` is valid for `bytes.len()` bytes; optional UTF-16
        // hint buffers are NUL-terminated and live for the duration of the call.
        let status = unsafe {
            ffi::fm_decoder_open_memory(
                bytes.as_ptr(),
                bytes.len(),
                mime_wide.as_ref().map_or(ptr::null(), |v| v.as_ptr()),
                origin_wide.as_ref().map_or(ptr::null(), |v| v.as_ptr()),
                &mut raw,
            )
        };
        error::check(status)?;
        Self::from_raw(raw)
    }

    /// Opens an in-memory media buffer with explicit MIME, filename, and size-cap
    /// options.
    #[cfg(unix)]
    pub fn open_bytes_with_options(bytes: &[u8], options: &OpenOptions<'_>) -> Result<Self> {
        if bytes.is_empty() {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }
        let limit = options.max_input_bytes.min(MAX_INPUT_BYTES);
        if bytes.len() > limit {
            return Err(Error::new(ErrorKind::TooLarge));
        }

        let (backend, probe) = UnixDecoderBackend::parse(bytes)?;
        Ok(Self {
            backend,
            probe,
            _not_send_sync: PhantomData,
        })
    }

    /// Opens a local media file path.
    ///
    /// Network URLs (`http://`, `https://`, etc.) are rejected so all network
    /// traffic stays inside `feather-net`.
    pub fn open_file<P: AsRef<Path>>(path: P) -> Result<Self> {
        let path_ref = path.as_ref();
        let os_str = path_ref.as_os_str();
        if os_str.is_empty() {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }
        if let Some(text) = os_str.to_str()
            && text.contains("://")
        {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }
        // Verify the local file exists and is readable before decoding.
        let meta = std::fs::metadata(path_ref).map_err(|e| Error::from_io(&e))?;
        if !meta.is_file() {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }

        #[cfg(windows)]
        {
            let wide = encode_os_utf16_nul(os_str)?;
            let mut raw: *mut ffi::FmDecoder = ptr::null_mut();
            // SAFETY: `wide` is a valid NUL-terminated UTF-16 path string.
            let status = unsafe { ffi::fm_decoder_open_file(wide.as_ptr(), &mut raw) };
            error::check(status)?;
            Self::from_raw(raw)
        }

        #[cfg(unix)]
        {
            if meta.len() > MAX_INPUT_BYTES as u64 {
                return Err(Error::new(ErrorKind::TooLarge));
            }
            let bytes = std::fs::read(path_ref).map_err(|e| Error::from_io(&e))?;
            Self::open_bytes(&bytes, None)
        }
    }

    #[cfg(windows)]
    fn from_raw(raw: *mut ffi::FmDecoder) -> Result<Self> {
        let non_null = NonNull::new(raw).ok_or_else(|| Error::new(ErrorKind::Internal))?;
        let mut raw_probe = ffi::FmProbe::default();
        // SAFETY: `non_null` was just returned by `fm_decoder_open_*`.
        let status = unsafe { ffi::fm_decoder_probe(non_null.as_ptr(), &mut raw_probe) };
        if status != ffi::FM_OK {
            // SAFETY: clean up native handle on probe failure.
            unsafe { ffi::fm_decoder_destroy(non_null.as_ptr()) };
            return Err(error::status_to_error(status));
        }

        let probe = MediaProbe {
            duration_secs: sanitize_non_negative(raw_probe.duration_secs),
            has_video: raw_probe.has_video != 0,
            has_audio: raw_probe.has_audio != 0,
            video_width: raw_probe.video_width,
            video_height: raw_probe.video_height,
            fps: sanitize_non_negative(raw_probe.fps),
            audio_channels: raw_probe.audio_channels,
            audio_sample_rate: raw_probe.audio_sample_rate,
            audio_bits_per_sample: raw_probe.audio_bits_per_sample,
            seekable: raw_probe.seekable != 0,
        };

        Ok(Self {
            raw: non_null,
            probe,
            _not_send_sync: PhantomData,
        })
    }

    /// Returns metadata probed from the media container.
    pub fn probe(&self) -> MediaProbe {
        self.probe
    }

    /// Decodes the next video frame as top-down RGBA8, or returns `Ok(None)` at
    /// end-of-stream (or if the media has no video stream).
    pub fn next_video_frame(&mut self) -> Result<Option<VideoFrame>> {
        if !self.probe.has_video {
            return Ok(None);
        }

        #[cfg(windows)]
        {
            let mut ctx = VideoSinkContext::default();
            // SAFETY: `self.raw` is live and `ctx` outlives the synchronous call.
            let status = unsafe {
                ffi::fm_decoder_read_video(
                    self.raw.as_ptr(),
                    video_sink_trampoline,
                    (&mut ctx as *mut VideoSinkContext).cast::<c_void>(),
                )
            };
            if status == ffi::FM_EOF {
                return Ok(None);
            }
            error::check(status)?;

            let frame = ctx.frame.ok_or_else(|| Error::new(ErrorKind::Internal))?;
            // Refresh cached video dimensions in case a dynamic format change occurred.
            self.probe.video_width = frame.width;
            self.probe.video_height = frame.height;
            Ok(Some(frame))
        }

        #[cfg(unix)]
        {
            self.backend.next_video_frame()
        }
    }

    /// Decodes the next audio chunk as interleaved `f32` PCM, or returns
    /// `Ok(None)` at end-of-stream (or if the media has no audio stream).
    pub fn next_audio_chunk(&mut self) -> Result<Option<AudioChunk>> {
        if !self.probe.has_audio {
            return Ok(None);
        }

        #[cfg(windows)]
        {
            let mut ctx = AudioSinkContext::default();
            // SAFETY: `self.raw` is live and `ctx` outlives the synchronous call.
            let status = unsafe {
                ffi::fm_decoder_read_audio(
                    self.raw.as_ptr(),
                    audio_sink_trampoline,
                    (&mut ctx as *mut AudioSinkContext).cast::<c_void>(),
                )
            };
            if status == ffi::FM_EOF {
                return Ok(None);
            }
            error::check(status)?;

            let chunk = ctx.chunk.ok_or_else(|| Error::new(ErrorKind::Internal))?;
            self.probe.audio_sample_rate = chunk.sample_rate;
            self.probe.audio_channels = chunk.channels;
            Ok(Some(chunk))
        }

        #[cfg(unix)]
        {
            self.backend.next_audio_chunk()
        }
    }

    /// Seeks the media stream to `secs` (clamped to `[0.0, duration]`), flushing
    /// internal reader state.
    pub fn seek(&mut self, secs: f64) -> Result<()> {
        if !secs.is_finite() {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }
        let mut clamped = secs.max(0.0);
        if self.probe.duration_secs > 0.0 && clamped > self.probe.duration_secs {
            clamped = self.probe.duration_secs;
        }
        #[cfg(windows)]
        {
            // SAFETY: `self.raw` is live.
            let status = unsafe { ffi::fm_decoder_seek(self.raw.as_ptr(), clamped) };
            error::check(status)
        }
        #[cfg(unix)]
        {
            self.backend.seek(clamped);
            Ok(())
        }
    }
}

#[cfg(windows)]
impl Drop for MediaDecoder {
    fn drop(&mut self) {
        // SAFETY: `self.raw` was allocated by `fm_decoder_open_*` and is destroyed once.
        unsafe { ffi::fm_decoder_destroy(self.raw.as_ptr()) };
    }
}

#[cfg(windows)]
#[derive(Default)]
struct VideoSinkContext {
    frame: Option<VideoFrame>,
}

#[cfg(windows)]
#[derive(Default)]
struct AudioSinkContext {
    chunk: Option<AudioChunk>,
}

// SAFETY: invoked synchronously by `fm_decoder_read_video` with the valid
// `VideoSinkContext` pointer passed in `user_data`. Never panics or unwinds.
#[cfg(windows)]
unsafe extern "C" fn video_sink_trampoline(
    user_data: *mut c_void,
    width: u32,
    height: u32,
    pts_secs: f64,
    duration_secs: f64,
    out_rgba_buf: *mut *mut u8,
    out_rgba_cap: *mut usize,
) -> ffi::FmStatus {
    if user_data.is_null() || out_rgba_buf.is_null() || out_rgba_cap.is_null() {
        return ffi::FM_ERR_INTERNAL;
    }
    if width == 0 || height == 0 || width > MAX_VIDEO_WIDTH || height > MAX_VIDEO_HEIGHT {
        return ffi::FM_ERR_TOO_LARGE;
    }
    let Some(byte_len) = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return ffi::FM_ERR_TOO_LARGE;
    };

    let mut rgba = Vec::new();
    if rgba.try_reserve_exact(byte_len).is_err() {
        return ffi::FM_ERR_OUT_OF_MEMORY;
    }
    rgba.resize(byte_len, 0u8);

    // SAFETY: `user_data` points to the caller's stack `VideoSinkContext`.
    let ctx = unsafe { &mut *user_data.cast::<VideoSinkContext>() };
    ctx.frame = Some(VideoFrame {
        width,
        height,
        pts_secs: sanitize_non_negative(pts_secs),
        duration_secs: sanitize_non_negative(duration_secs),
        rgba,
    });

    if let Some(frame) = ctx.frame.as_mut() {
        // SAFETY: output pointers were checked non-null above.
        unsafe {
            *out_rgba_buf = frame.rgba.as_mut_ptr();
            *out_rgba_cap = frame.rgba.len();
        }
        ffi::FM_OK
    } else {
        ffi::FM_ERR_INTERNAL
    }
}

// SAFETY: invoked synchronously by `fm_decoder_read_audio` with the valid
// `AudioSinkContext` pointer passed in `user_data`. Never panics or unwinds.
#[cfg(windows)]
unsafe extern "C" fn audio_sink_trampoline(
    user_data: *mut c_void,
    sample_rate: u32,
    channels: u32,
    sample_count: usize,
    pts_secs: f64,
    duration_secs: f64,
    out_samples_buf: *mut *mut f32,
    out_samples_cap: *mut usize,
) -> ffi::FmStatus {
    if user_data.is_null() || out_samples_buf.is_null() || out_samples_cap.is_null() {
        return ffi::FM_ERR_INTERNAL;
    }
    if sample_count > MAX_AUDIO_CHUNK_SAMPLES {
        return ffi::FM_ERR_TOO_LARGE;
    }

    let mut samples = Vec::new();
    if sample_count > 0 {
        if samples.try_reserve_exact(sample_count).is_err() {
            return ffi::FM_ERR_OUT_OF_MEMORY;
        }
        samples.resize(sample_count, 0.0f32);
    }

    // SAFETY: `user_data` points to the caller's stack `AudioSinkContext`.
    let ctx = unsafe { &mut *user_data.cast::<AudioSinkContext>() };
    ctx.chunk = Some(AudioChunk {
        pts_secs: sanitize_non_negative(pts_secs),
        duration_secs: sanitize_non_negative(duration_secs),
        sample_rate,
        channels,
        samples,
    });

    if let Some(chunk) = ctx.chunk.as_mut() {
        // SAFETY: output pointers were checked non-null above.
        unsafe {
            *out_samples_buf = if chunk.samples.is_empty() {
                ptr::null_mut()
            } else {
                chunk.samples.as_mut_ptr()
            };
            *out_samples_cap = chunk.samples.len();
        }
        ffi::FM_OK
    } else {
        ffi::FM_ERR_INTERNAL
    }
}

#[cfg(windows)]
fn sanitize_non_negative(v: f64) -> f64 {
    if v.is_finite() && v > 0.0 { v } else { 0.0 }
}

#[cfg(windows)]
fn encode_utf16_nul(text: &str) -> Result<Vec<u16>> {
    if text.len() > 4096 {
        return Err(Error::new(ErrorKind::InvalidArgument));
    }
    let mut out = Vec::new();
    if out.try_reserve_exact(text.len().saturating_add(1)).is_err() {
        return Err(Error::new(ErrorKind::OutOfMemory));
    }
    for unit in text.encode_utf16() {
        if unit == 0 {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }
        out.push(unit);
    }
    out.push(0);
    Ok(out)
}

#[cfg(windows)]
fn encode_os_utf16_nul(text: &OsStr) -> Result<Vec<u16>> {
    let mut out = Vec::new();
    for unit in text.encode_wide() {
        if unit == 0 {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }
        if out.try_reserve(1).is_err() {
            return Err(Error::new(ErrorKind::OutOfMemory));
        }
        out.push(unit);
    }
    if out.try_reserve(1).is_err() {
        return Err(Error::new(ErrorKind::OutOfMemory));
    }
    out.push(0);
    Ok(out)
}

#[cfg(windows)]
fn resolve_hints<'a>(
    bytes: &[u8],
    mime_hint: Option<&'a str>,
    origin_hint: Option<&'a str>,
) -> (Option<&'a str>, Option<&'a str>) {
    let clean_mime = mime_hint
        .map(|s| s.split(';').next().unwrap_or("").trim())
        .filter(|s| !s.is_empty());

    let sniffed = sniff_container(bytes);

    let final_mime = clean_mime.or(sniffed.map(|(m, _)| m));
    let final_origin = origin_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| final_mime.and_then(default_origin_for_mime))
        .or(sniffed.map(|(_, o)| o));

    (final_mime, final_origin)
}

#[cfg(windows)]
fn default_origin_for_mime(mime: &str) -> Option<&'static str> {
    if mime.eq_ignore_ascii_case("audio/wav")
        || mime.eq_ignore_ascii_case("audio/x-wav")
        || mime.eq_ignore_ascii_case("audio/wave")
        || mime.eq_ignore_ascii_case("audio/vnd.wave")
    {
        Some("memory.wav")
    } else if mime.eq_ignore_ascii_case("video/x-msvideo")
        || mime.eq_ignore_ascii_case("video/avi")
        || mime.eq_ignore_ascii_case("video/msvideo")
    {
        Some("memory.avi")
    } else if mime.eq_ignore_ascii_case("video/mp4") {
        Some("memory.mp4")
    } else if mime.eq_ignore_ascii_case("audio/mp4") || mime.eq_ignore_ascii_case("audio/x-m4a") {
        Some("memory.m4a")
    } else if mime.eq_ignore_ascii_case("audio/aac") || mime.eq_ignore_ascii_case("audio/aacp") {
        Some("memory.aac")
    } else if mime.eq_ignore_ascii_case("audio/mpeg") || mime.eq_ignore_ascii_case("audio/mp3") {
        Some("memory.mp3")
    } else if mime.eq_ignore_ascii_case("audio/flac") || mime.eq_ignore_ascii_case("audio/x-flac") {
        Some("memory.flac")
    } else if mime.eq_ignore_ascii_case("video/quicktime") {
        Some("memory.mov")
    } else if mime.eq_ignore_ascii_case("video/x-ms-wmv")
        || mime.eq_ignore_ascii_case("video/x-ms-asf")
    {
        Some("memory.wmv")
    } else if mime.eq_ignore_ascii_case("audio/x-ms-wma") {
        Some("memory.wma")
    } else if mime.eq_ignore_ascii_case("video/3gpp") || mime.eq_ignore_ascii_case("audio/3gpp") {
        Some("memory.3gp")
    } else {
        None
    }
}

#[cfg(windows)]
fn sniff_container(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" {
        if &bytes[8..12] == b"WAVE" {
            return Some(("audio/wav", "memory.wav"));
        }
        if &bytes[8..12] == b"AVI " {
            return Some(("video/x-msvideo", "memory.avi"));
        }
    }
    if bytes.len() >= 8 && &bytes[4..8] == b"ftyp" {
        return Some(("video/mp4", "memory.mp4"));
    }
    if bytes.len() >= 4 && &bytes[0..4] == b"fLaC" {
        return Some(("audio/flac", "memory.flac"));
    }
    if bytes.len() >= 3 && &bytes[0..3] == b"ID3" {
        return Some(("audio/mpeg", "memory.mp3"));
    }
    if bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0 {
        let layer = (bytes[1] >> 1) & 0x03;
        if layer == 0x01 || layer == 0x02 || layer == 0x03 {
            return Some(("audio/mpeg", "memory.mp3"));
        }
    }
    if bytes.len() >= 8 && bytes[0..8] == [0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11] {
        return Some(("video/x-ms-wmv", "memory.wmv"));
    }
    None
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WavSampleFormat {
    PcmU8,
    PcmI16,
    PcmI24,
    PcmI32,
    Float32,
    Float64,
}

#[cfg(unix)]
#[derive(Debug)]
struct UnixWavDecoder {
    data: Vec<u8>,
    format: WavSampleFormat,
    sample_rate: u32,
    channels: u16,
    block_align: usize,
    total_frames: usize,
    frame_cursor: usize,
}

#[cfg(unix)]
#[derive(Debug)]
struct UnixAviDecoder {
    bytes: Vec<u8>,
    width: u32,
    height: u32,
    bpp: u16,
    bottom_up: bool,
    fps: f64,
    frame_ranges: Vec<(usize, usize)>,
    frame_cursor: usize,
}

#[cfg(unix)]
#[derive(Debug)]
enum UnixDecoderBackend {
    Wav(UnixWavDecoder),
    Avi(UnixAviDecoder),
}

#[cfg(unix)]
impl UnixDecoderBackend {
    fn parse(bytes: &[u8]) -> Result<(Self, MediaProbe)> {
        if bytes.len() < 12 {
            return Err(Error::new(ErrorKind::BadMedia));
        }
        if &bytes[0..4] == b"RIFF" {
            let form = &bytes[8..12];
            if form == b"WAVE" {
                return Self::parse_wav(bytes);
            }
            if form == b"AVI " {
                return Self::parse_avi(bytes);
            }
            return Err(Error::new(ErrorKind::UnsupportedFormat));
        }
        Err(Error::new(ErrorKind::UnsupportedFormat))
    }

    fn parse_wav(bytes: &[u8]) -> Result<(Self, MediaProbe)> {
        const WAVE_FORMAT_PCM: u16 = 0x0001;
        const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
        const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
        const KSDATAFORMAT_SUBTYPE_PCM: [u8; 16] = [
            0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38,
            0x9B, 0x71,
        ];
        const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: [u8; 16] = [
            0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38,
            0x9B, 0x71,
        ];

        let mut offset = 12usize;
        let mut fmt_info: Option<(WavSampleFormat, u16, u32, u16, usize)> = None;
        let mut data_slice: Option<&[u8]> = None;

        while offset + 8 <= bytes.len() {
            let id = &bytes[offset..offset + 4];
            let chunk_len = read_u32_le(bytes, offset + 4)? as usize;
            let payload_start = offset + 8;
            let Some(payload_end) = payload_start.checked_add(chunk_len) else {
                return Err(Error::new(ErrorKind::BadMedia));
            };
            if payload_end > bytes.len() {
                // Truncated fmt chunk is always fatal; truncated data chunk on a valid
                // header fails cleanly if no complete frame or if truncated before header ends.
                if id == b"fmt " || fmt_info.is_none() {
                    return Err(Error::new(ErrorKind::BadMedia));
                }
                if id == b"data" && data_slice.is_none() {
                    data_slice = Some(&bytes[payload_start..]);
                }
                break;
            }
            let payload = &bytes[payload_start..payload_end];

            if id == b"fmt " {
                if payload.len() < 16 {
                    return Err(Error::new(ErrorKind::BadMedia));
                }
                let mut format_tag = read_u16_le(payload, 0)?;
                let channels = read_u16_le(payload, 2)?;
                let sample_rate = read_u32_le(payload, 4)?;
                let block_align = read_u16_le(payload, 12)? as usize;
                let bits_per_sample = read_u16_le(payload, 14)?;

                if format_tag == WAVE_FORMAT_EXTENSIBLE {
                    if payload.len() < 40 {
                        return Err(Error::new(ErrorKind::BadMedia));
                    }
                    let subformat = &payload[24..40];
                    if subformat == KSDATAFORMAT_SUBTYPE_PCM {
                        format_tag = WAVE_FORMAT_PCM;
                    } else if subformat == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
                        format_tag = WAVE_FORMAT_IEEE_FLOAT;
                    } else {
                        return Err(Error::new(ErrorKind::UnsupportedFormat));
                    }
                }

                if channels == 0 || channels > 8 || sample_rate == 0 || sample_rate > 384_000 {
                    return Err(Error::new(ErrorKind::BadMedia));
                }

                let sample_fmt = match (format_tag, bits_per_sample) {
                    (WAVE_FORMAT_PCM, 8) => WavSampleFormat::PcmU8,
                    (WAVE_FORMAT_PCM, 16) => WavSampleFormat::PcmI16,
                    (WAVE_FORMAT_PCM, 24) => WavSampleFormat::PcmI24,
                    (WAVE_FORMAT_PCM, 32) => WavSampleFormat::PcmI32,
                    (WAVE_FORMAT_IEEE_FLOAT, 32) => WavSampleFormat::Float32,
                    (WAVE_FORMAT_IEEE_FLOAT, 64) => WavSampleFormat::Float64,
                    (WAVE_FORMAT_PCM | WAVE_FORMAT_IEEE_FLOAT, _) => {
                        return Err(Error::new(ErrorKind::UnsupportedFormat));
                    }
                    _ => return Err(Error::new(ErrorKind::UnsupportedFormat)),
                };

                let bytes_per_sample = (bits_per_sample / 8) as usize;
                let expected_block_align = (channels as usize)
                    .checked_mul(bytes_per_sample)
                    .ok_or_else(|| Error::new(ErrorKind::BadMedia))?;
                if block_align < expected_block_align || expected_block_align == 0 {
                    return Err(Error::new(ErrorKind::BadMedia));
                }

                fmt_info = Some((
                    sample_fmt,
                    channels,
                    sample_rate,
                    bits_per_sample,
                    block_align,
                ));
            } else if id == b"data" && data_slice.is_none() {
                data_slice = Some(payload);
            }

            let padded_len = chunk_len.saturating_add(chunk_len & 1);
            let Some(next) = payload_start.checked_add(padded_len) else {
                break;
            };
            offset = next;
        }

        let Some((format, channels, sample_rate, bits_per_sample, block_align)) = fmt_info else {
            return Err(Error::new(ErrorKind::BadMedia));
        };
        let Some(raw_data) = data_slice else {
            return Err(Error::new(ErrorKind::BadMedia));
        };

        let total_frames = raw_data.len() / block_align;
        let usable_bytes = total_frames * block_align;
        let mut owned_data = Vec::new();
        if owned_data.try_reserve_exact(usable_bytes).is_err() {
            return Err(Error::new(ErrorKind::OutOfMemory));
        }
        owned_data.extend_from_slice(&raw_data[..usable_bytes]);

        let duration_secs = total_frames as f64 / sample_rate as f64;
        let probe = MediaProbe {
            duration_secs,
            has_video: false,
            has_audio: true,
            video_width: 0,
            video_height: 0,
            fps: 0.0,
            audio_channels: channels as u32,
            audio_sample_rate: sample_rate,
            audio_bits_per_sample: bits_per_sample as u32,
            seekable: true,
        };

        Ok((
            Self::Wav(UnixWavDecoder {
                data: owned_data,
                format,
                sample_rate,
                channels,
                block_align,
                total_frames,
                frame_cursor: 0,
            }),
            probe,
        ))
    }

    fn parse_avi(bytes: &[u8]) -> Result<(Self, MediaProbe)> {
        let mut avih_usec_per_frame: u32 = 0;
        let mut avih_total_frames: u32 = 0;
        let mut avih_width: u32 = 0;
        let mut avih_height: u32 = 0;
        let mut has_avih = false;

        let mut vid_scale: u32 = 0;
        let mut vid_rate: u32 = 0;
        let mut vid_length: u32 = 0;
        let mut strf_width: i32 = 0;
        let mut strf_height: i32 = 0;
        let mut strf_bpp: u16 = 0;
        let mut strf_compression: u32 = 0;
        let mut has_vid_strf = false;

        let mut frame_ranges: Vec<(usize, usize)> = Vec::new();

        let mut offset = 12usize;
        while offset + 8 <= bytes.len() {
            let id = &bytes[offset..offset + 4];
            let chunk_len = read_u32_le(bytes, offset + 4)? as usize;
            let payload_start = offset + 8;
            let Some(payload_end) = payload_start.checked_add(chunk_len) else {
                return Err(Error::new(ErrorKind::BadMedia));
            };
            if payload_end > bytes.len() {
                return Err(Error::new(ErrorKind::BadMedia));
            }

            if id == b"LIST" && chunk_len >= 4 {
                let list_type = &bytes[payload_start..payload_start + 4];
                let list_body_start = payload_start + 4;
                let list_body_end = payload_end;

                if list_type == b"hdrl" {
                    let mut p = list_body_start;
                    while p + 8 <= list_body_end {
                        let cid = &bytes[p..p + 4];
                        let clen = read_u32_le(bytes, p + 4)? as usize;
                        let cstart = p + 8;
                        let Some(cend) = cstart.checked_add(clen) else {
                            return Err(Error::new(ErrorKind::BadMedia));
                        };
                        if cend > list_body_end {
                            return Err(Error::new(ErrorKind::BadMedia));
                        }
                        if cid == b"avih" {
                            if clen < 40 {
                                return Err(Error::new(ErrorKind::BadMedia));
                            }
                            avih_usec_per_frame = read_u32_le(bytes, cstart)?;
                            avih_total_frames = read_u32_le(bytes, cstart + 16)?;
                            avih_width = read_u32_le(bytes, cstart + 32)?;
                            avih_height = read_u32_le(bytes, cstart + 36)?;
                            has_avih = true;
                        } else if cid == b"LIST"
                            && clen >= 4
                            && &bytes[cstart..cstart + 4] == b"strl"
                        {
                            let mut sp = cstart + 4;
                            let mut is_vids = false;
                            while sp + 8 <= cend {
                                let sid = &bytes[sp..sp + 4];
                                let slen = read_u32_le(bytes, sp + 4)? as usize;
                                let sstart = sp + 8;
                                let Some(send) = sstart.checked_add(slen) else {
                                    return Err(Error::new(ErrorKind::BadMedia));
                                };
                                if send > cend {
                                    return Err(Error::new(ErrorKind::BadMedia));
                                }
                                if sid == b"strh" && slen >= 36 {
                                    if &bytes[sstart..sstart + 4] == b"vids" {
                                        is_vids = true;
                                        vid_scale = read_u32_le(bytes, sstart + 20)?;
                                        vid_rate = read_u32_le(bytes, sstart + 24)?;
                                        vid_length = read_u32_le(bytes, sstart + 32)?;
                                    }
                                } else if sid == b"strf" && is_vids && slen >= 40 && !has_vid_strf {
                                    strf_width = read_i32_le(bytes, sstart + 4)?;
                                    strf_height = read_i32_le(bytes, sstart + 8)?;
                                    strf_bpp = read_u16_le(bytes, sstart + 14)?;
                                    strf_compression = read_u32_le(bytes, sstart + 16)?;
                                    has_vid_strf = true;
                                }
                                sp = sstart.saturating_add(slen.saturating_add(slen & 1));
                            }
                        }
                        p = cstart.saturating_add(clen.saturating_add(clen & 1));
                    }
                } else if list_type == b"movi" {
                    collect_avi_movi_frames(
                        bytes,
                        list_body_start,
                        list_body_end,
                        &mut frame_ranges,
                    )?;
                }
            }

            let padded_len = chunk_len.saturating_add(chunk_len & 1);
            let Some(next) = payload_start.checked_add(padded_len) else {
                break;
            };
            offset = next;
        }

        if !has_avih || !has_vid_strf {
            return Err(Error::new(ErrorKind::BadMedia));
        }

        // Only uncompressed BI_RGB (0) 24-bit and 32-bit DIB video streams are decoded.
        if strf_compression != 0 || (strf_bpp != 24 && strf_bpp != 32) {
            return Err(Error::new(ErrorKind::UnsupportedFormat));
        }

        if strf_width <= 0 || strf_height == 0 || strf_height == i32::MIN {
            return Err(Error::new(ErrorKind::BadMedia));
        }
        let width = strf_width as u32;
        let height = strf_height.unsigned_abs();
        let bottom_up = strf_height > 0;

        if avih_width > MAX_VIDEO_WIDTH
            || avih_height > MAX_VIDEO_HEIGHT
            || width > MAX_VIDEO_WIDTH
            || height > MAX_VIDEO_HEIGHT
        {
            return Err(Error::new(ErrorKind::TooLarge));
        }
        if width == 0 || height == 0 {
            return Err(Error::new(ErrorKind::BadMedia));
        }

        let fps = if vid_scale > 0 && vid_rate > 0 {
            vid_rate as f64 / vid_scale as f64
        } else if avih_usec_per_frame > 0 {
            1_000_000.0 / avih_usec_per_frame as f64
        } else {
            0.0
        };

        let frame_count = if !frame_ranges.is_empty() {
            frame_ranges.len() as u32
        } else if vid_length > 0 {
            vid_length
        } else {
            avih_total_frames
        };
        let duration_secs = if fps > 0.0 && frame_count > 0 {
            frame_count as f64 / fps
        } else {
            0.0
        };

        let mut owned_bytes = Vec::new();
        if owned_bytes.try_reserve_exact(bytes.len()).is_err() {
            return Err(Error::new(ErrorKind::OutOfMemory));
        }
        owned_bytes.extend_from_slice(bytes);

        let probe = MediaProbe {
            duration_secs,
            has_video: true,
            has_audio: false,
            video_width: width,
            video_height: height,
            fps,
            audio_channels: 0,
            audio_sample_rate: 0,
            audio_bits_per_sample: 0,
            seekable: true,
        };

        Ok((
            Self::Avi(UnixAviDecoder {
                bytes: owned_bytes,
                width,
                height,
                bpp: strf_bpp,
                bottom_up,
                fps,
                frame_ranges,
                frame_cursor: 0,
            }),
            probe,
        ))
    }

    fn next_video_frame(&mut self) -> Result<Option<VideoFrame>> {
        let Self::Avi(avi) = self else {
            return Ok(None);
        };
        let Some(&(start, end)) = avi.frame_ranges.get(avi.frame_cursor) else {
            return Ok(None);
        };
        let frame_idx = avi.frame_cursor;
        avi.frame_cursor += 1;

        let payload = avi
            .bytes
            .get(start..end)
            .ok_or_else(|| Error::new(ErrorKind::BadMedia))?;
        let bytes_per_pixel = (avi.bpp / 8) as usize;
        let raw_row_bytes = (avi.width as usize)
            .checked_mul(bytes_per_pixel)
            .ok_or_else(|| Error::new(ErrorKind::TooLarge))?;
        let row_stride = (raw_row_bytes + 3) & !3;
        let required_bytes = row_stride
            .checked_mul(avi.height as usize)
            .ok_or_else(|| Error::new(ErrorKind::TooLarge))?;
        if payload.len() < required_bytes {
            return Err(Error::new(ErrorKind::BadMedia));
        }

        let rgba_len = (avi.width as usize)
            .checked_mul(avi.height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| Error::new(ErrorKind::TooLarge))?;
        let mut rgba = Vec::new();
        if rgba.try_reserve_exact(rgba_len).is_err() {
            return Err(Error::new(ErrorKind::OutOfMemory));
        }
        rgba.resize(rgba_len, 0u8);

        let w = avi.width as usize;
        let h = avi.height as usize;
        for visual_y in 0..h {
            let src_y = if avi.bottom_up {
                h - 1 - visual_y
            } else {
                visual_y
            };
            let src_row = src_y * row_stride;
            let dst_row = visual_y * w * 4;
            for x in 0..w {
                let s = src_row + x * bytes_per_pixel;
                let d = dst_row + x * 4;
                rgba[d] = payload[s + 2]; // R
                rgba[d + 1] = payload[s + 1]; // G
                rgba[d + 2] = payload[s]; // B
                rgba[d + 3] = 0xFF; // Opaque alpha
            }
        }

        let duration_secs = if avi.fps > 0.0 { 1.0 / avi.fps } else { 0.0 };
        let pts_secs = frame_idx as f64 * duration_secs;

        Ok(Some(VideoFrame {
            width: avi.width,
            height: avi.height,
            pts_secs,
            duration_secs,
            rgba,
        }))
    }

    fn next_audio_chunk(&mut self) -> Result<Option<AudioChunk>> {
        let Self::Wav(wav) = self else {
            return Ok(None);
        };
        if wav.frame_cursor >= wav.total_frames {
            return Ok(None);
        }

        let ch = wav.channels as usize;
        let max_frames_by_cap = (MAX_AUDIO_CHUNK_SAMPLES / ch).max(1);
        let chunk_frames = 4096usize
            .min(max_frames_by_cap)
            .min(wav.total_frames - wav.frame_cursor);
        let sample_count = chunk_frames
            .checked_mul(ch)
            .ok_or_else(|| Error::new(ErrorKind::TooLarge))?;

        let mut samples = Vec::new();
        if samples.try_reserve_exact(sample_count).is_err() {
            return Err(Error::new(ErrorKind::OutOfMemory));
        }

        let start_frame = wav.frame_cursor;
        for frame_i in 0..chunk_frames {
            let base = (start_frame + frame_i) * wav.block_align;
            for ch_i in 0..ch {
                let sample = decode_wav_sample(&wav.data, base, ch_i, wav.format)?;
                samples.push(sample);
            }
        }
        wav.frame_cursor += chunk_frames;

        let sr = wav.sample_rate as f64;
        let pts_secs = start_frame as f64 / sr;
        let duration_secs = chunk_frames as f64 / sr;

        Ok(Some(AudioChunk {
            pts_secs,
            duration_secs,
            sample_rate: wav.sample_rate,
            channels: wav.channels as u32,
            samples,
        }))
    }

    fn seek(&mut self, clamped_secs: f64) {
        match self {
            Self::Wav(wav) => {
                let target_frame = (clamped_secs * wav.sample_rate as f64).round() as usize;
                wav.frame_cursor = target_frame.min(wav.total_frames);
            }
            Self::Avi(avi) => {
                let target_frame = if avi.fps > 0.0 {
                    (clamped_secs * avi.fps).floor() as usize
                } else {
                    0
                };
                avi.frame_cursor = target_frame.min(avi.frame_ranges.len());
            }
        }
    }
}

#[cfg(unix)]
fn collect_avi_movi_frames(
    bytes: &[u8],
    start: usize,
    end: usize,
    out: &mut Vec<(usize, usize)>,
) -> Result<()> {
    let mut p = start;
    while p + 8 <= end {
        let id = &bytes[p..p + 4];
        let clen = read_u32_le(bytes, p + 4)? as usize;
        let cstart = p + 8;
        let Some(cend) = cstart.checked_add(clen) else {
            return Err(Error::new(ErrorKind::BadMedia));
        };
        if cend > end {
            return Err(Error::new(ErrorKind::BadMedia));
        }
        if id == b"LIST" && clen >= 4 && &bytes[cstart..cstart + 4] == b"rec " {
            collect_avi_movi_frames(bytes, cstart + 4, cend, out)?;
        } else if &id[2..4] == b"db" || &id[2..4] == b"dc" {
            out.push((cstart, cend));
        }
        p = cstart.saturating_add(clen.saturating_add(clen & 1));
    }
    Ok(())
}

#[cfg(unix)]
fn decode_wav_sample(
    data: &[u8],
    frame_base: usize,
    channel: usize,
    format: WavSampleFormat,
) -> Result<f32> {
    match format {
        WavSampleFormat::PcmU8 => {
            let b = *data
                .get(frame_base + channel)
                .ok_or_else(|| Error::new(ErrorKind::BadMedia))?;
            Ok((b as f32 - 128.0) / 128.0)
        }
        WavSampleFormat::PcmI16 => {
            let off = frame_base + channel * 2;
            let raw = data
                .get(off..off + 2)
                .ok_or_else(|| Error::new(ErrorKind::BadMedia))?;
            let val = i16::from_le_bytes([raw[0], raw[1]]);
            Ok((val as f32 / 32768.0).clamp(-1.0, 1.0))
        }
        WavSampleFormat::PcmI24 => {
            let off = frame_base + channel * 3;
            let raw = data
                .get(off..off + 3)
                .ok_or_else(|| Error::new(ErrorKind::BadMedia))?;
            let sign_ext = if raw[2] & 0x80 != 0 { 0xFFu8 } else { 0x00u8 };
            let val = i32::from_le_bytes([raw[0], raw[1], raw[2], sign_ext]);
            Ok((val as f32 / 8_388_608.0).clamp(-1.0, 1.0))
        }
        WavSampleFormat::PcmI32 => {
            let off = frame_base + channel * 4;
            let raw = data
                .get(off..off + 4)
                .ok_or_else(|| Error::new(ErrorKind::BadMedia))?;
            let val = i32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
            Ok((val as f32 / 2_147_483_648.0).clamp(-1.0, 1.0))
        }
        WavSampleFormat::Float32 => {
            let off = frame_base + channel * 4;
            let raw = data
                .get(off..off + 4)
                .ok_or_else(|| Error::new(ErrorKind::BadMedia))?;
            let val = f32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
            Ok(if val.is_finite() { val } else { 0.0 })
        }
        WavSampleFormat::Float64 => {
            let off = frame_base + channel * 8;
            let raw = data
                .get(off..off + 8)
                .ok_or_else(|| Error::new(ErrorKind::BadMedia))?;
            let val = f64::from_le_bytes([
                raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
            ]) as f32;
            Ok(if val.is_finite() { val } else { 0.0 })
        }
    }
}

#[cfg(unix)]
fn read_u16_le(buf: &[u8], off: usize) -> Result<u16> {
    let s = buf
        .get(off..off + 2)
        .ok_or_else(|| Error::new(ErrorKind::BadMedia))?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

#[cfg(unix)]
fn read_u32_le(buf: &[u8], off: usize) -> Result<u32> {
    let s = buf
        .get(off..off + 4)
        .ok_or_else(|| Error::new(ErrorKind::BadMedia))?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

#[cfg(unix)]
fn read_i32_le(buf: &[u8], off: usize) -> Result<i32> {
    let s = buf
        .get(off..off + 4)
        .ok_or_else(|| Error::new(ErrorKind::BadMedia))?;
    Ok(i32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    unsafe extern "system" {
        fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
        fn CoUninitialize();
    }

    #[test]
    fn sta_thread_coexistence_handles_rpc_e_changed_mode() {
        const COINIT_APARTMENTTHREADED: u32 = 0x2;

        // Build a minimal valid 16-bit mono PCM WAV (100 samples at 8000 Hz).
        let frames: u32 = 100;
        let data_bytes = frames * 2;
        let mut wav = Vec::with_capacity(44 + data_bytes as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&8000u32.to_le_bytes());
        wav.extend_from_slice(&16000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_bytes.to_le_bytes());
        for i in 0..frames {
            let sample = ((i as i16).wrapping_mul(100)).to_le_bytes();
            wav.extend_from_slice(&sample);
        }

        // Run on a dedicated thread initialized in STA (matching `feather-gfx` /
        // Win32 UI threads) so `CoInitializeEx(COINIT_MULTITHREADED)` returns
        // `RPC_E_CHANGED_MODE` and must be tolerated without calling
        // `CoUninitialize` out of turn.
        let handle = std::thread::spawn(move || {
            // SAFETY: fresh test thread with no prior COM init.
            let hr = unsafe { CoInitializeEx(ptr::null_mut(), COINIT_APARTMENTTHREADED) };
            assert!(hr >= 0, "STA CoInitializeEx failed: 0x{hr:08X}");

            {
                let mut dec =
                    MediaDecoder::open_bytes(&wav, Some("audio/wav")).expect("open on STA thread");
                let probe = dec.probe();
                assert!(probe.has_audio);
                assert_eq!(probe.audio_sample_rate, 8000);
                let mut total = 0usize;
                while let Some(chunk) = dec.next_audio_chunk().expect("read chunk on STA") {
                    total += chunk.samples.len();
                }
                assert_eq!(total, 100);
            }

            // SAFETY: balances the STA CoInitializeEx above.
            unsafe { CoUninitialize() };
        });
        handle.join().expect("STA coexistence thread panicked");
    }
}

#[cfg(all(test, unix))]
mod unix_tests {
    use super::*;

    fn build_wav(
        format_tag: u16,
        bits: u16,
        channels: u16,
        sample_rate: u32,
        payload: &[u8],
    ) -> Vec<u8> {
        let block_align = channels * (bits / 8);
        let byte_rate = sample_rate * block_align as u32;
        let data_len = payload.len() as u32;
        let mut wav = Vec::with_capacity(44 + payload.len());
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&format_tag.to_le_bytes());
        wav.extend_from_slice(&channels.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&byte_rate.to_le_bytes());
        wav.extend_from_slice(&block_align.to_le_bytes());
        wav.extend_from_slice(&bits.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.extend_from_slice(payload);
        wav
    }

    #[test]
    fn unix_wav_decodes_8_24_32_pcm_and_f32_ieee_float() {
        // 8-bit unsigned PCM: 128 -> 0.0, 255 -> ~0.992, 0 -> -1.0
        let wav8 = build_wav(1, 8, 1, 8_000, &[128, 255, 0]);
        let mut d8 = MediaDecoder::open_bytes(&wav8, Some("audio/wav")).expect("open 8-bit wav");
        let c8 = d8.next_audio_chunk().expect("read").expect("chunk");
        assert!((c8.samples[0] - 0.0).abs() < 1e-6);
        assert!(c8.samples[1] > 0.98);
        assert!((c8.samples[2] + 1.0).abs() < 1e-6);

        // 24-bit signed PCM: +0x400000 -> +0.5, -0x400000 -> -0.5
        let wav24 = build_wav(1, 24, 1, 16_000, &[0x00, 0x00, 0x40, 0x00, 0x00, 0xC0]);
        let mut d24 = MediaDecoder::open_bytes(&wav24, None).expect("open 24-bit wav");
        let c24 = d24.next_audio_chunk().expect("read").expect("chunk");
        assert!((c24.samples[0] - 0.5).abs() < 1e-5);
        assert!((c24.samples[1] + 0.5).abs() < 1e-5);

        // 32-bit signed PCM: +0x4000_0000 -> +0.5
        let mut p32 = Vec::new();
        p32.extend_from_slice(&0x4000_0000i32.to_le_bytes());
        p32.extend_from_slice(&(-0x4000_0000i32).to_le_bytes());
        let wav32 = build_wav(1, 32, 1, 48_000, &p32);
        let mut d32 = MediaDecoder::open_bytes(&wav32, None).expect("open 32-bit wav");
        let c32 = d32.next_audio_chunk().expect("read").expect("chunk");
        assert!((c32.samples[0] - 0.5).abs() < 1e-5);
        assert!((c32.samples[1] + 0.5).abs() < 1e-5);

        // 32-bit IEEE float PCM (including NaN sanitization -> 0.0)
        let mut pf32 = Vec::new();
        pf32.extend_from_slice(&0.25f32.to_le_bytes());
        pf32.extend_from_slice(&(-0.75f32).to_le_bytes());
        pf32.extend_from_slice(&f32::NAN.to_le_bytes());
        let wavf32 = build_wav(3, 32, 1, 44_100, &pf32);
        let mut df32 = MediaDecoder::open_bytes(&wavf32, None).expect("open f32 wav");
        let cf32 = df32.next_audio_chunk().expect("read").expect("chunk");
        assert!((cf32.samples[0] - 0.25).abs() < 1e-6);
        assert!((cf32.samples[1] + 0.75).abs() < 1e-6);
        assert_eq!(cf32.samples[2], 0.0);
    }
}
