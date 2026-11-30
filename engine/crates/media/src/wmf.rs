//! Safe Rust wrapper around the Windows Media Foundation native decoder.

use std::ffi::{OsStr, c_void};
use std::marker::PhantomData;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{self, NonNull};

use crate::error::{self, Error, ErrorKind, Result};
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

/// Safe RAII handle to a Windows Media Foundation `IMFSourceReader`.
///
/// Not `Send` or `Sync`: each decoder belongs to the thread that created it.
pub struct MediaDecoder {
    raw: NonNull<ffi::FmDecoder>,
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

    /// Opens a local media file path via Windows Media Foundation.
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
        // Verify the local file exists and is readable before handing to WMF.
        let meta = std::fs::metadata(path_ref).map_err(|e| Error::from_io(&e))?;
        if !meta.is_file() {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }

        let wide = encode_os_utf16_nul(os_str)?;
        let mut raw: *mut ffi::FmDecoder = ptr::null_mut();
        // SAFETY: `wide` is a valid NUL-terminated UTF-16 path string.
        let status = unsafe { ffi::fm_decoder_open_file(wide.as_ptr(), &mut raw) };
        error::check(status)?;
        Self::from_raw(raw)
    }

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

    /// Decodes the next audio chunk as interleaved `f32` PCM, or returns
    /// `Ok(None)` at end-of-stream (or if the media has no audio stream).
    pub fn next_audio_chunk(&mut self) -> Result<Option<AudioChunk>> {
        if !self.probe.has_audio {
            return Ok(None);
        }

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
        // SAFETY: `self.raw` is live.
        let status = unsafe { ffi::fm_decoder_seek(self.raw.as_ptr(), clamped) };
        error::check(status)
    }
}

impl Drop for MediaDecoder {
    fn drop(&mut self) {
        // SAFETY: `self.raw` was allocated by `fm_decoder_open_*` and is destroyed once.
        unsafe { ffi::fm_decoder_destroy(self.raw.as_ptr()) };
    }
}

#[derive(Default)]
struct VideoSinkContext {
    frame: Option<VideoFrame>,
}

#[derive(Default)]
struct AudioSinkContext {
    chunk: Option<AudioChunk>,
}

// SAFETY: invoked synchronously by `fm_decoder_read_video` with the valid
// `VideoSinkContext` pointer passed in `user_data`. Never panics or unwinds.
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

fn sanitize_non_negative(v: f64) -> f64 {
    if v.is_finite() && v > 0.0 { v } else { 0.0 }
}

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

#[cfg(test)]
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
