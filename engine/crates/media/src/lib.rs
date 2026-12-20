//! Feather engine HTML5 `<audio>` and `<video>` media decoding, native Windows
//! WASAPI audio output, W3C WebVTT `<track>` parsing, and playback state
//! controller over Windows Media Foundation.
//!
//! # Architecture
//!
//! - [`MediaDecoder`] wraps a thin RAII C++ Windows Media Foundation
//!   `IMFSourceReader` (`native/wmf.cpp`) supporting zero-disk in-memory
//!   streams (`SHCreateMemStream` + `MFCreateMFByteStreamOnStream` with
//!   `MF_BYTESTREAM_CONTENT_TYPE` and `MF_BYTESTREAM_ORIGIN_NAME` hints) and
//!   local files.
//! - [`AudioOutput`] wraps a thin RAII C++ Windows WASAPI shared-mode audio
//!   render stream (`native/wasapi.cpp`) with automatic PCM resampling/mixing
//!   (`AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM`), NaN/Inf sanitization, and
//!   graceful [`ErrorKind::AudioUnavailable`] fallback when no endpoint is
//!   available or access is denied in a sandbox. [`AudioSink`],
//!   [`NullAudioSink`], and [`MemoryAudioSink`] provide pure-Rust sink
//!   abstractions for headless execution and deterministic testing.
//! - [`parse_webvtt`], [`WebVttTrack`], [`WebVttCue`], and [`TextTrack`]
//!   implement a `#![forbid(unsafe_code)]` W3C WebVTT `<track>` subtitle parser.
//! - [`can_play_type`] implements pure-Rust HTML5
//!   `HTMLMediaElement.canPlayType()` MIME + `codecs="..."` capability queries
//!   aligned with Windows Media Foundation's native codecs.
//! - [`MediaController`] implements the pure-Rust HTML5 playback state machine
//!   (`ReadyState`, `NetworkState`, `MediaEvent`, playback clock, looping,
//!   seeking, single-frame cache, [`MediaController::release_frame`] for
//!   background-tab memory compaction, [`MediaController::pump_audio`] for
//!   [`AudioSink`] playback, and attached [`TextTrack`] subtitle lookup).
//!
//! # Threads
//!
//! [`MediaDecoder`], [`AudioOutput`], and [`MediaController`] are `!Send` and
//! `!Sync`: each native handle belongs to the thread that created it
//! (balancing COM apartment initialization cleanly alongside STA UI threads
//! such as `feather-gfx`). Multiple threads may decode concurrently;
//! process-wide `MFStartup` / `MFShutdown` calls are serialized and
//! reference-counted in the native layer.

#![deny(unsafe_code)]

#[cfg_attr(windows, allow(unsafe_code))]
mod audio;
mod element;
mod error;
#[cfg(windows)]
#[allow(unsafe_code)]
mod ffi;
mod mime;
mod vtt;
#[cfg_attr(windows, allow(unsafe_code))]
mod wmf;

pub use audio::{
    AudioOutput, AudioSink, DEFAULT_MEMORY_SINK_MAX_FRAMES, MAX_AUDIO_CHANNELS,
    MAX_AUDIO_SAMPLE_RATE, MIN_AUDIO_SAMPLE_RATE, MemoryAudioSink, NullAudioSink, sanitize_sample,
};
pub use element::{MediaController, MediaEvent, NetworkState, ReadyState};
pub use error::{Error, ErrorKind, Result};
pub use mime::{CanPlay, can_play_type};
pub use vtt::{
    CueAlign, CueLine, MAX_VTT_BYTES, MAX_VTT_CUES, TextTrack, TextTrackKind, TextTrackMode,
    WebVttCue, WebVttSettings, WebVttTrack, WritingDirection, parse_timestamp, parse_webvtt,
    strip_cue_markup,
};
pub use wmf::{
    AudioChunk, MAX_AUDIO_CHUNK_SAMPLES, MAX_INPUT_BYTES, MAX_VIDEO_HEIGHT, MAX_VIDEO_WIDTH,
    MediaDecoder, MediaProbe, OpenOptions, VideoFrame,
};
