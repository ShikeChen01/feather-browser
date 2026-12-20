//! Native Windows WASAPI audio output backend and pure-Rust [`AudioSink`]
//! abstractions ([`AudioOutput`], [`NullAudioSink`], [`MemoryAudioSink`]).

use std::fmt;
use std::marker::PhantomData;
#[cfg(windows)]
use std::ptr::{self, NonNull};

#[cfg(windows)]
use crate::error;
use crate::error::{Error, ErrorKind, Result};
#[cfg(windows)]
use crate::ffi;

/// Minimum supported output sample rate in Hz.
pub const MIN_AUDIO_SAMPLE_RATE: u32 = 8_000;

/// Maximum supported output sample rate in Hz.
pub const MAX_AUDIO_SAMPLE_RATE: u32 = 384_000;

/// Maximum supported output channel count (up to 7.1 surround).
pub const MAX_AUDIO_CHANNELS: u16 = 8;

/// Default maximum buffered frames retained by [`MemoryAudioSink`].
pub const DEFAULT_MEMORY_SINK_MAX_FRAMES: usize = 1024 * 1024;

/// Sanitizes an `f32` PCM sample so non-finite (`NaN`/`±Inf`) values become
/// silence (`0.0`) and out-of-range amplitudes are clamped to `[-1.0, 1.0]`.
#[inline]
pub fn sanitize_sample(sample: f32) -> f32 {
    if sample.is_finite() {
        sample.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// Sanitizes a volume parameter to `[0.0, 1.0]`, treating non-finite values as `0.0`.
#[inline]
fn sanitize_volume(volume: f32) -> f32 {
    if volume.is_finite() {
        volume.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn validate_format(sample_rate: u32, channels: u16) -> Result<()> {
    if !(MIN_AUDIO_SAMPLE_RATE..=MAX_AUDIO_SAMPLE_RATE).contains(&sample_rate)
        || channels == 0
        || channels > MAX_AUDIO_CHANNELS
    {
        return Err(Error::new(ErrorKind::InvalidArgument));
    }
    Ok(())
}

/// Abstract audio playback sink consumed by [`crate::MediaController::pump_audio`].
///
/// Implemented by:
/// - [`AudioOutput`] (real Windows WASAPI shared-mode render endpoint),
/// - [`NullAudioSink`] (headless / sandboxed no-op sink), and
/// - [`MemoryAudioSink`] (deterministic in-memory capture sink for testing).
pub trait AudioSink {
    /// Starts or resumes audio playback.
    fn start(&mut self) -> Result<()>;

    /// Stops (pauses) audio playback.
    fn stop(&mut self) -> Result<()>;

    /// Flushes all buffered audio frames (used on seek or source reload).
    fn reset(&mut self) -> Result<()>;

    /// Sets effective output gain in `[0.0, 1.0]` (`0.0` mutes playback).
    fn set_volume(&mut self, volume: f32) -> Result<()>;

    /// Returns the number of sample frames that can currently be written
    /// without blocking.
    fn available_frames(&self) -> Result<u32>;

    /// Writes up to `available_frames()` interleaved `f32` PCM frames without
    /// blocking, returning the number of frames accepted.
    fn write_frames(&mut self, interleaved_f32: &[f32]) -> Result<usize>;
}

/// Safe RAII handle to a native audio output stream.
///
/// On Windows this wraps a WASAPI shared-mode render endpoint (`IAudioClient` +
/// `IAudioRenderClient` + `ISimpleAudioVolume`). On headless Unix hosts
/// [`AudioOutput::open`] validates parameters and returns
/// [`ErrorKind::AudioUnavailable`].
///
/// Not `Send` or `Sync`: each `AudioOutput` belongs to the thread that created
/// it so COM apartment rules are respected cleanly on both MTA workers and STA
/// UI threads.
pub struct AudioOutput {
    #[cfg(windows)]
    raw: NonNull<ffi::FmAudioOutput>,
    sample_rate: u32,
    channels: u16,
    buffer_size: u32,
    _not_send_sync: PhantomData<*mut ()>,
}

impl fmt::Debug for AudioOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AudioOutput")
            .field("sample_rate", &self.sample_rate)
            .field("channels", &self.channels)
            .field("buffer_size", &self.buffer_size)
            .finish()
    }
}

impl AudioOutput {
    /// Opens the system default audio render endpoint in shared mode using
    /// 32-bit IEEE float PCM.
    ///
    /// Returns [`ErrorKind::AudioUnavailable`] when no audio device exists,
    /// the audio service is stopped, or access is denied (e.g. inside a
    /// sandbox or headless CI / Unix host).
    #[cfg(windows)]
    pub fn open(sample_rate: u32, channels: u16) -> Result<Self> {
        validate_format(sample_rate, channels)?;

        let mut raw: *mut ffi::FmAudioOutput = ptr::null_mut();
        // SAFETY: `raw` is a valid out-pointer; C++ validates all parameters
        // and sets `raw` on `FM_OK`.
        let status = unsafe { ffi::fm_audio_output_open(sample_rate, channels, &mut raw) };
        error::check(status)?;

        let non_null = NonNull::new(raw).ok_or_else(|| Error::new(ErrorKind::Internal))?;
        let mut buffer_size: u32 = 0;
        // SAFETY: `non_null` was just returned by `fm_audio_output_open`.
        let buf_status =
            unsafe { ffi::fm_audio_output_buffer_size(non_null.as_ptr(), &mut buffer_size) };
        if buf_status != ffi::FM_OK {
            // SAFETY: release native handle on query failure.
            unsafe { ffi::fm_audio_output_destroy(non_null.as_ptr()) };
            return Err(error::status_to_error(buf_status));
        }

        Ok(Self {
            raw: non_null,
            sample_rate,
            channels,
            buffer_size,
            _not_send_sync: PhantomData,
        })
    }

    /// Opens the system default audio render endpoint in shared mode using
    /// 32-bit IEEE float PCM.
    ///
    /// Validates `sample_rate` (`8_000..=384_000`) and `channels` (`1..=8`),
    /// then returns [`ErrorKind::AudioUnavailable`] in headless Unix
    /// environments (matching headless WASAPI behavior).
    #[cfg(unix)]
    pub fn open(sample_rate: u32, channels: u16) -> Result<Self> {
        validate_format(sample_rate, channels)?;
        Err(Error::new(ErrorKind::AudioUnavailable))
    }

    /// Configured output sample rate in Hz.
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Configured output channel count (`1..=8`).
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// Total allocated render ring-buffer capacity in sample frames.
    pub const fn buffer_size(&self) -> u32 {
        self.buffer_size
    }

    /// Starts the audio stream (idempotent if already started).
    pub fn start(&mut self) -> Result<()> {
        #[cfg(windows)]
        {
            // SAFETY: `self.raw` is a live `FmAudioOutput` owned by `self`.
            let status = unsafe { ffi::fm_audio_output_start(self.raw.as_ptr()) };
            error::check(status)
        }
        #[cfg(unix)]
        {
            Err(Error::new(ErrorKind::AudioUnavailable))
        }
    }

    /// Stops the audio stream (idempotent if already stopped).
    pub fn stop(&mut self) -> Result<()> {
        #[cfg(windows)]
        {
            // SAFETY: `self.raw` is a live `FmAudioOutput` owned by `self`.
            let status = unsafe { ffi::fm_audio_output_stop(self.raw.as_ptr()) };
            error::check(status)
        }
        #[cfg(unix)]
        {
            Err(Error::new(ErrorKind::AudioUnavailable))
        }
    }

    /// Flushes all buffered audio frames (used on seek).
    pub fn reset(&mut self) -> Result<()> {
        #[cfg(windows)]
        {
            // SAFETY: `self.raw` is a live `FmAudioOutput` owned by `self`.
            let status = unsafe { ffi::fm_audio_output_reset(self.raw.as_ptr()) };
            error::check(status)
        }
        #[cfg(unix)]
        {
            Err(Error::new(ErrorKind::AudioUnavailable))
        }
    }

    /// Sets effective volume clamped to `[0.0, 1.0]`. Passing `0.0` (or a
    /// non-finite value) also sets session mute.
    pub fn set_volume(&mut self, volume: f32) -> Result<()> {
        let clamped = sanitize_volume(volume);
        #[cfg(windows)]
        {
            let muted = u8::from(clamped <= 0.0);
            // SAFETY: `self.raw` is a live `FmAudioOutput` owned by `self`.
            let status =
                unsafe { ffi::fm_audio_output_set_volume(self.raw.as_ptr(), clamped, muted) };
            error::check(status)
        }
        #[cfg(unix)]
        {
            let _ = clamped;
            Err(Error::new(ErrorKind::AudioUnavailable))
        }
    }

    /// Number of writable frames currently free in the render buffer.
    pub fn available_frames(&self) -> Result<u32> {
        #[cfg(windows)]
        {
            let mut frames: u32 = 0;
            // SAFETY: `self.raw` is live and `frames` is a valid out-pointer.
            let status =
                unsafe { ffi::fm_audio_output_available_frames(self.raw.as_ptr(), &mut frames) };
            error::check(status)?;
            Ok(frames)
        }
        #[cfg(unix)]
        {
            Err(Error::new(ErrorKind::AudioUnavailable))
        }
    }

    /// Number of frames currently queued in the render buffer.
    pub fn buffered_frames(&self) -> Result<u32> {
        #[cfg(windows)]
        {
            let mut frames: u32 = 0;
            // SAFETY: `self.raw` is live and `frames` is a valid out-pointer.
            let status =
                unsafe { ffi::fm_audio_output_buffered_frames(self.raw.as_ptr(), &mut frames) };
            error::check(status)?;
            Ok(frames)
        }
        #[cfg(unix)]
        {
            Err(Error::new(ErrorKind::AudioUnavailable))
        }
    }

    /// Writes up to `available_frames()` interleaved `f32` PCM frames without
    /// blocking. Non-finite samples (`NaN`/`±Inf`) are sanitized to `0.0` and
    /// finite samples are clamped to `[-1.0, 1.0]`.
    ///
    /// Returns the number of frames written, or [`ErrorKind::InvalidArgument`]
    /// if `interleaved_f32.len()` is not a multiple of `self.channels()`.
    pub fn write_frames(&mut self, interleaved_f32: &[f32]) -> Result<usize> {
        let ch = self.channels as usize;
        if !interleaved_f32.len().is_multiple_of(ch) {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }
        if interleaved_f32.is_empty() {
            return Ok(0);
        }
        #[cfg(windows)]
        {
            let frame_count = interleaved_f32.len() / ch;
            let mut written: usize = 0;
            // SAFETY: `self.raw` is live and `interleaved_f32` holds
            // `frame_count * self.channels` contiguous floats.
            let status = unsafe {
                ffi::fm_audio_output_write_frames(
                    self.raw.as_ptr(),
                    interleaved_f32.as_ptr(),
                    frame_count,
                    &mut written,
                )
            };
            error::check(status)?;
            Ok(written)
        }
        #[cfg(unix)]
        {
            Err(Error::new(ErrorKind::AudioUnavailable))
        }
    }
}

impl Drop for AudioOutput {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            // SAFETY: `self.raw` was allocated by `fm_audio_output_open` and is
            // destroyed exactly once here.
            unsafe { ffi::fm_audio_output_destroy(self.raw.as_ptr()) };
        }
    }
}

impl AudioSink for AudioOutput {
    fn start(&mut self) -> Result<()> {
        AudioOutput::start(self)
    }

    fn stop(&mut self) -> Result<()> {
        AudioOutput::stop(self)
    }

    fn reset(&mut self) -> Result<()> {
        AudioOutput::reset(self)
    }

    fn set_volume(&mut self, volume: f32) -> Result<()> {
        AudioOutput::set_volume(self, volume)
    }

    fn available_frames(&self) -> Result<u32> {
        AudioOutput::available_frames(self)
    }

    fn write_frames(&mut self, interleaved_f32: &[f32]) -> Result<usize> {
        AudioOutput::write_frames(self, interleaved_f32)
    }
}

/// Deterministic no-op [`AudioSink`] for headless environments and sandboxed
/// renderers without hardware audio access.
#[derive(Clone, Debug)]
pub struct NullAudioSink {
    sample_rate: u32,
    channels: u16,
    volume: f32,
    started: bool,
    frames_written: u64,
    reset_count: u64,
    window_frames: u32,
}

impl NullAudioSink {
    /// Creates a new no-op audio sink for the given PCM format.
    pub fn new(sample_rate: u32, channels: u16) -> Result<Self> {
        validate_format(sample_rate, channels)?;
        Ok(Self {
            sample_rate,
            channels,
            volume: 1.0,
            started: false,
            frames_written: 0,
            reset_count: 0,
            window_frames: sample_rate.max(1024),
        })
    }

    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub const fn channels(&self) -> u16 {
        self.channels
    }

    pub const fn volume(&self) -> f32 {
        self.volume
    }

    pub const fn is_started(&self) -> bool {
        self.started
    }

    pub const fn total_frames_written(&self) -> u64 {
        self.frames_written
    }

    pub const fn reset_count(&self) -> u64 {
        self.reset_count
    }
}

impl AudioSink for NullAudioSink {
    fn start(&mut self) -> Result<()> {
        self.started = true;
        Ok(())
    }

    fn stop(&mut self) -> Result<()> {
        self.started = false;
        Ok(())
    }

    fn reset(&mut self) -> Result<()> {
        self.reset_count = self.reset_count.saturating_add(1);
        Ok(())
    }

    fn set_volume(&mut self, volume: f32) -> Result<()> {
        self.volume = sanitize_volume(volume);
        Ok(())
    }

    fn available_frames(&self) -> Result<u32> {
        Ok(self.window_frames)
    }

    fn write_frames(&mut self, interleaved_f32: &[f32]) -> Result<usize> {
        let ch = self.channels as usize;
        if !interleaved_f32.len().is_multiple_of(ch) {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }
        let req_frames = interleaved_f32.len() / ch;
        let accepted = req_frames.min(self.window_frames as usize);
        self.frames_written = self.frames_written.saturating_add(accepted as u64);
        Ok(accepted)
    }
}

/// Deterministic in-memory [`AudioSink`] that captures sanitized, volume-scaled
/// interleaved `f32` PCM frames for headless testing and verification.
#[derive(Clone, Debug)]
pub struct MemoryAudioSink {
    sample_rate: u32,
    channels: u16,
    volume: f32,
    started: bool,
    max_frames: usize,
    samples: Vec<f32>,
    total_frames_written: u64,
    reset_count: u64,
}

impl MemoryAudioSink {
    /// Creates an in-memory sink with the default bounded frame capacity
    /// ([`DEFAULT_MEMORY_SINK_MAX_FRAMES`]).
    pub fn new(sample_rate: u32, channels: u16) -> Result<Self> {
        Self::with_max_frames(sample_rate, channels, DEFAULT_MEMORY_SINK_MAX_FRAMES)
    }

    /// Creates an in-memory sink bounded to at most `max_frames` buffered frames
    /// (clamped to [`DEFAULT_MEMORY_SINK_MAX_FRAMES`]), useful for simulating
    /// finite WASAPI ring-buffer backpressure.
    pub fn with_max_frames(sample_rate: u32, channels: u16, max_frames: usize) -> Result<Self> {
        validate_format(sample_rate, channels)?;
        if max_frames == 0 {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }
        Ok(Self {
            sample_rate,
            channels,
            volume: 1.0,
            started: false,
            max_frames: max_frames.min(DEFAULT_MEMORY_SINK_MAX_FRAMES),
            samples: Vec::new(),
            total_frames_written: 0,
            reset_count: 0,
        })
    }

    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub const fn channels(&self) -> u16 {
        self.channels
    }

    pub const fn volume(&self) -> f32 {
        self.volume
    }

    pub const fn is_started(&self) -> bool {
        self.started
    }

    pub const fn max_frames(&self) -> usize {
        self.max_frames
    }

    /// Number of frames currently buffered in memory.
    pub fn buffered_frames(&self) -> usize {
        self.samples.len() / self.channels as usize
    }

    /// Total frames accepted across the lifetime of this sink (including prior
    /// to resets/drains).
    pub const fn total_frames_written(&self) -> u64 {
        self.total_frames_written
    }

    /// Number of times [`AudioSink::reset`] was called.
    pub const fn reset_count(&self) -> u64 {
        self.reset_count
    }

    /// Captured interleaved `f32` PCM samples (sanitized and scaled by `volume`).
    pub fn samples(&self) -> &[f32] {
        &self.samples
    }

    /// Takes all buffered samples, freeing buffer space for subsequent writes.
    pub fn take_samples(&mut self) -> Vec<f32> {
        std::mem::take(&mut self.samples)
    }

    /// Clears all buffered samples without incrementing `reset_count`.
    pub fn clear(&mut self) {
        self.samples.clear();
    }
}

impl AudioSink for MemoryAudioSink {
    fn start(&mut self) -> Result<()> {
        self.started = true;
        Ok(())
    }

    fn stop(&mut self) -> Result<()> {
        self.started = false;
        Ok(())
    }

    fn reset(&mut self) -> Result<()> {
        self.samples.clear();
        self.reset_count = self.reset_count.saturating_add(1);
        Ok(())
    }

    fn set_volume(&mut self, volume: f32) -> Result<()> {
        self.volume = sanitize_volume(volume);
        Ok(())
    }

    fn available_frames(&self) -> Result<u32> {
        let free = self.max_frames.saturating_sub(self.buffered_frames());
        Ok(free.min(u32::MAX as usize) as u32)
    }

    fn write_frames(&mut self, interleaved_f32: &[f32]) -> Result<usize> {
        let ch = self.channels as usize;
        if !interleaved_f32.len().is_multiple_of(ch) {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }
        if interleaved_f32.is_empty() {
            return Ok(0);
        }

        let req_frames = interleaved_f32.len() / ch;
        let avail_frames = self.max_frames.saturating_sub(self.buffered_frames());
        let to_write = req_frames.min(avail_frames);
        if to_write == 0 {
            return Ok(0);
        }

        let sample_count = to_write
            .checked_mul(ch)
            .ok_or_else(|| Error::new(ErrorKind::TooLarge))?;
        if self.samples.try_reserve(sample_count).is_err() {
            return Err(Error::new(ErrorKind::OutOfMemory));
        }

        let gain = self.volume;
        for &raw in &interleaved_f32[..sample_count] {
            self.samples.push(sanitize_sample(raw) * gain);
        }
        self.total_frames_written = self.total_frames_written.saturating_add(to_write as u64);
        Ok(to_write)
    }
}
