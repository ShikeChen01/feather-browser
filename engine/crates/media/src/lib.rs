//! Feather engine HTML5 `<audio>` and `<video>` media decoding and playback
//! state controller over Windows Media Foundation.
//!
//! # Architecture
//!
//! - [`MediaDecoder`] wraps a thin RAII C++ Windows Media Foundation
//!   `IMFSourceReader` (`native/wmf.cpp`) supporting zero-disk in-memory
//!   streams (`SHCreateMemStream` + `MFCreateMFByteStreamOnStream` with
//!   `MF_BYTESTREAM_CONTENT_TYPE` and `MF_BYTESTREAM_ORIGIN_NAME` hints) and
//!   local files.
//! - [`can_play_type`] implements pure-Rust HTML5
//!   `HTMLMediaElement.canPlayType()` MIME + `codecs="..."` capability queries
//!   aligned with Windows Media Foundation's native codecs.
//! - [`MediaController`] implements the pure-Rust HTML5 playback state machine
//!   (`ReadyState`, `NetworkState`, `MediaEvent`, playback clock, looping,
//!   seeking, single-frame cache, and [`MediaController::release_frame`] for
//!   background-tab memory compaction).
//!
//! # Threads
//!
//! [`MediaDecoder`] and [`MediaController`] are `!Send` and `!Sync`: each
//! decoder belongs to the thread that created it (balancing COM apartment
//! initialization cleanly alongside STA UI threads such as `feather-gfx`).
//! Multiple threads may decode concurrently; process-wide `MFStartup` /
//! `MFShutdown` calls are serialized and reference-counted in the native layer.

#![deny(unsafe_code)]

mod element;
mod error;
#[allow(unsafe_code)]
mod ffi;
mod mime;
#[allow(unsafe_code)]
mod wmf;

pub use element::{MediaController, MediaEvent, NetworkState, ReadyState};
pub use error::{Error, ErrorKind, Result};
pub use mime::{CanPlay, can_play_type};
pub use wmf::{
    AudioChunk, MAX_AUDIO_CHUNK_SAMPLES, MAX_INPUT_BYTES, MAX_VIDEO_HEIGHT, MAX_VIDEO_WIDTH,
    MediaDecoder, MediaProbe, OpenOptions, VideoFrame,
};
