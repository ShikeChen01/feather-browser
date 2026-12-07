//! Pure-Rust HTML5 `<audio>` / `<video>` playback state controller.
//!
//! Keeps at most **one** decoded [`VideoFrame`] resident in memory at a time
//! and supports [`MediaController::release_frame`] for background-tab memory
//! compaction.

use std::path::Path;

use crate::audio::AudioSink;
use crate::error::{Error, ErrorKind, Result};
use crate::vtt::{TextTrack, TextTrackMode, WebVttCue};
use crate::wmf::{AudioChunk, MediaDecoder, MediaProbe, OpenOptions, VideoFrame};

const MAX_QUEUED_EVENTS: usize = 1024;
const MAX_PULL_FRAMES_PER_STEP: usize = 240;
const MAX_AUDIO_PUMP_ITERATIONS: usize = 32;
const MAX_TEXT_TRACKS: usize = 64;
const SEEK_FAST_FORWARD_THRESHOLD_SECS: f64 = 2.0;
const FRAME_EPSILON_SECS: f64 = 1e-6;

/// HTML5 `HTMLMediaElement.readyState`.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ReadyState {
    HaveNothing = 0,
    HaveMetadata = 1,
    HaveCurrentData = 2,
    HaveFutureData = 3,
    HaveEnoughData = 4,
}

/// HTML5 `HTMLMediaElement.networkState`.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NetworkState {
    Empty = 0,
    Idle = 1,
    Loading = 2,
    NoSource = 3,
}

/// HTML5 media lifecycle and playback events emitted by [`MediaController`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MediaEvent {
    LoadStart,
    LoadedMetadata,
    LoadedData,
    CanPlay,
    CanPlayThrough,
    Play,
    Playing,
    Pause,
    Seeking,
    Seeked,
    TimeUpdate,
    Ended,
    VolumeChange,
    RateChange,
    Error,
}

#[derive(Debug)]
struct PendingAudio {
    samples: Vec<f32>,
    offset: usize,
    channels: usize,
}

/// Pure-Rust HTML5 `<audio>`/`<video>` playback controller owning an optional
/// [`MediaDecoder`], a single-frame decoded [`VideoFrame`] cache, optional
/// pending audio slice for non-blocking [`AudioSink`] pumping, and attached
/// [`TextTrack`] subtitle tracks.
#[derive(Debug)]
pub struct MediaController {
    decoder: Option<MediaDecoder>,
    probe: Option<MediaProbe>,
    current_frame: Option<VideoFrame>,
    ready_state: ReadyState,
    network_state: NetworkState,
    current_time: f64,
    paused: bool,
    ended: bool,
    volume: f64,
    muted: bool,
    loop_: bool,
    playback_rate: f64,
    video_eof: bool,
    audio_eof: bool,
    audio_needs_reset: bool,
    pending_audio: Option<PendingAudio>,
    frame_released: bool,
    events: Vec<MediaEvent>,
    text_tracks: Vec<TextTrack>,
}

impl Default for MediaController {
    fn default() -> Self {
        Self::new()
    }
}

impl MediaController {
    /// Creates an empty media controller with `NetworkState::Empty` and
    /// `ReadyState::HaveNothing`.
    pub fn new() -> Self {
        Self {
            decoder: None,
            probe: None,
            current_frame: None,
            ready_state: ReadyState::HaveNothing,
            network_state: NetworkState::Empty,
            current_time: 0.0,
            paused: true,
            ended: false,
            volume: 1.0,
            muted: false,
            loop_: false,
            playback_rate: 1.0,
            video_eof: false,
            audio_eof: false,
            audio_needs_reset: false,
            pending_audio: None,
            frame_released: false,
            events: Vec::new(),
            text_tracks: Vec::new(),
        }
    }

    /// Opens an in-memory media buffer and attaches it to this controller.
    /// Emits `MediaEvent::Error` and transitions to `NetworkState::NoSource` on failure.
    pub fn load_bytes(&mut self, bytes: &[u8], mime_hint: Option<&str>) -> Result<()> {
        let options = OpenOptions {
            mime_hint,
            ..OpenOptions::default()
        };
        self.load_bytes_with_options(bytes, &options)
    }

    /// Opens an in-memory media buffer with explicit options and attaches it.
    pub fn load_bytes_with_options(
        &mut self,
        bytes: &[u8],
        options: &OpenOptions<'_>,
    ) -> Result<()> {
        self.reset_media_state();
        self.network_state = NetworkState::Loading;
        self.push_event(MediaEvent::LoadStart);

        match MediaDecoder::open_bytes_with_options(bytes, options) {
            Ok(decoder) => self.finish_attach(decoder, false),
            Err(err) => {
                self.network_state = NetworkState::NoSource;
                self.ready_state = ReadyState::HaveNothing;
                self.push_event(MediaEvent::Error);
                Err(err)
            }
        }
    }

    /// Opens a local media file and attaches it to this controller.
    pub fn load_file<P: AsRef<Path>>(&mut self, path: P) -> Result<()> {
        self.reset_media_state();
        self.network_state = NetworkState::Loading;
        self.push_event(MediaEvent::LoadStart);

        match MediaDecoder::open_file(path) {
            Ok(decoder) => self.finish_attach(decoder, false),
            Err(err) => {
                self.network_state = NetworkState::NoSource;
                self.ready_state = ReadyState::HaveNothing;
                self.push_event(MediaEvent::Error);
                Err(err)
            }
        }
    }

    /// Attaches an already-opened [`MediaDecoder`] to this controller, probing
    /// metadata and priming the first video frame (if any).
    pub fn attach(&mut self, decoder: MediaDecoder) -> Result<()> {
        self.reset_media_state();
        self.network_state = NetworkState::Loading;
        self.finish_attach(decoder, true)
    }

    fn reset_media_state(&mut self) {
        let had_decoder = self.decoder.is_some();
        self.decoder = None;
        self.probe = None;
        self.current_frame = None;
        self.ready_state = ReadyState::HaveNothing;
        self.current_time = 0.0;
        self.paused = true;
        self.ended = false;
        self.video_eof = false;
        self.audio_eof = false;
        self.pending_audio = None;
        if had_decoder {
            self.audio_needs_reset = true;
        }
        self.frame_released = false;
    }

    fn finish_attach(&mut self, mut decoder: MediaDecoder, emit_load_start: bool) -> Result<()> {
        if emit_load_start {
            self.push_event(MediaEvent::LoadStart);
        }

        let probe = decoder.probe();
        self.probe = Some(probe);
        self.ready_state = ReadyState::HaveMetadata;
        self.push_event(MediaEvent::LoadedMetadata);

        if probe.has_video {
            match decoder.next_video_frame() {
                Ok(Some(frame)) => {
                    self.current_frame = Some(frame);
                }
                Ok(None) => {
                    self.video_eof = true;
                }
                Err(err) => {
                    self.probe = None;
                    self.ready_state = ReadyState::HaveNothing;
                    self.network_state = NetworkState::NoSource;
                    self.push_event(MediaEvent::Error);
                    return Err(err);
                }
            }
        }

        self.decoder = Some(decoder);
        self.network_state = NetworkState::Idle;
        self.ready_state = ReadyState::HaveEnoughData;
        self.push_event(MediaEvent::LoadedData);
        self.push_event(MediaEvent::CanPlay);
        self.push_event(MediaEvent::CanPlayThrough);
        Ok(())
    }

    /// Starts or resumes playback. If playback previously ended, seeks back to
    /// `0.0` before resuming.
    pub fn play(&mut self) -> Result<()> {
        if self.decoder.is_none() {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }

        let was_ended = self.ended;
        if was_ended {
            self.rewind_to_start()?;
        }

        if !self.paused && !was_ended {
            return Ok(());
        }

        self.paused = false;
        self.push_event(MediaEvent::Play);
        if self.ready_state >= ReadyState::HaveFutureData {
            self.push_event(MediaEvent::Playing);
        }
        Ok(())
    }

    /// Pauses playback.
    pub fn pause(&mut self) {
        if self.paused {
            return;
        }
        self.paused = true;
        self.push_event(MediaEvent::Pause);
    }

    /// Sets volume clamped to `[0.0, 1.0]`. Non-finite values are ignored.
    pub fn set_volume(&mut self, volume: f64) {
        if !volume.is_finite() {
            return;
        }
        let clamped = volume.clamp(0.0, 1.0);
        if (clamped - self.volume).abs() > f64::EPSILON {
            self.volume = clamped;
            self.push_event(MediaEvent::VolumeChange);
        }
    }

    /// Sets mute state.
    pub fn set_muted(&mut self, muted: bool) {
        if self.muted != muted {
            self.muted = muted;
            self.push_event(MediaEvent::VolumeChange);
        }
    }

    /// Enables or disables seamless looping at end-of-media.
    pub fn set_loop(&mut self, enabled: bool) {
        self.loop_ = enabled;
    }

    /// Sets playback rate clamped to `[0.0, 16.0]`. Non-finite values are ignored.
    pub fn set_playback_rate(&mut self, rate: f64) {
        if !rate.is_finite() {
            return;
        }
        let clamped = rate.clamp(0.0, 16.0);
        if (clamped - self.playback_rate).abs() > f64::EPSILON {
            self.playback_rate = clamped;
            self.push_event(MediaEvent::RateChange);
        }
    }

    /// Seeks playback to `secs` (clamped to `[0.0, duration]`) and decodes the
    /// video frame at the new position.
    pub fn seek(&mut self, secs: f64) -> Result<()> {
        if !secs.is_finite() {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }
        let Some(probe) = self.probe else {
            return Err(Error::new(ErrorKind::InvalidArgument));
        };

        let target = clamp_time(secs, probe.duration_secs);
        self.push_event(MediaEvent::Seeking);

        self.seek_decoder_and_decode(target)?;
        self.current_time = target;
        self.ended = false;
        self.frame_released = false;

        self.push_event(MediaEvent::Seeked);
        self.push_event(MediaEvent::TimeUpdate);
        Ok(())
    }

    /// Advances the playback clock by `dt_secs` (scaled by `playback_rate`),
    /// pulling only the video frame required for the new `current_time`.
    pub fn advance(&mut self, dt_secs: f64) -> Result<()> {
        if self.paused || self.ended || !dt_secs.is_finite() || dt_secs <= 0.0 {
            return Ok(());
        }
        let Some(probe) = self.probe else {
            return Ok(());
        };
        if self.playback_rate <= 0.0 {
            return Ok(());
        }

        let delta = dt_secs * self.playback_rate;
        let new_time = self.current_time + delta;
        let duration = probe.duration_secs;

        if duration > 0.0 && new_time >= duration {
            if self.loop_ {
                let mut wrapped = new_time % duration;
                if !wrapped.is_finite() || wrapped < 0.0 || wrapped >= duration {
                    wrapped = 0.0;
                }
                self.seek_decoder_and_decode(wrapped)?;
                self.current_time = wrapped;
                self.ended = false;
                self.frame_released = false;
                self.push_event(MediaEvent::TimeUpdate);
                return Ok(());
            }

            // Pull up to the final video frame before marking ended.
            if probe.has_video {
                self.pull_video_to(duration, delta)?;
            }
            self.current_time = duration;
            self.ended = true;
            self.push_event(MediaEvent::TimeUpdate);
            self.push_event(MediaEvent::Ended);
            return Ok(());
        }

        self.current_time = new_time;
        if probe.has_video {
            self.pull_video_to(new_time, delta)?;
            if duration == 0.0 && self.video_eof {
                if self.loop_ {
                    self.rewind_to_start()?;
                    self.push_event(MediaEvent::TimeUpdate);
                    return Ok(());
                }
                self.ended = true;
                self.push_event(MediaEvent::TimeUpdate);
                self.push_event(MediaEvent::Ended);
                return Ok(());
            }
        }

        self.push_event(MediaEvent::TimeUpdate);
        Ok(())
    }

    /// Drops the currently cached RGBA [`VideoFrame`] to immediately reclaim
    /// memory (e.g. when a tab moves to the background). Subsequent [`advance`]
    /// or [`ensure_frame`] calls re-decode the frame on demand.
    pub fn release_frame(&mut self) {
        self.current_frame = None;
        self.frame_released = true;
    }

    /// Ensures the current video frame for `current_time` is decoded and
    /// cached (for example after [`release_frame`] when a tab becomes visible).
    pub fn ensure_frame(&mut self) -> Result<Option<&VideoFrame>> {
        let Some(probe) = self.probe else {
            return Ok(None);
        };
        if !probe.has_video {
            return Ok(None);
        }
        if self.current_frame.is_none() {
            let target = self.current_time;
            if probe.seekable {
                self.seek_decoder_and_decode(target)?;
            } else {
                self.pull_video_to(target, 0.0)?;
            }
            self.frame_released = false;
        }
        Ok(self.current_frame.as_ref())
    }

    /// Pulls the next decoded audio chunk from the underlying decoder.
    pub fn pull_audio_chunk(&mut self) -> Result<Option<AudioChunk>> {
        match self.decoder.as_mut() {
            Some(dec) => dec.next_audio_chunk(),
            None => Ok(None),
        }
    }

    /// Pumps decoded PCM audio frames into `sink`, synchronizing playback state
    /// (`start` / `stop` / `reset` after seek or source reload) and applying
    /// [`Self::effective_volume`].
    ///
    /// Returns the number of sample frames written to `sink` during this call.
    /// Non-blocking: retains any partial decoded chunk internally if `sink`'s
    /// buffer fills before the chunk is consumed.
    pub fn pump_audio(&mut self, sink: &mut dyn AudioSink) -> Result<usize> {
        if self.audio_needs_reset {
            sink.reset()?;
            self.audio_needs_reset = false;
        }

        sink.set_volume(self.effective_volume() as f32)?;

        if !self.is_playing() || self.playback_rate <= 0.0 {
            sink.stop()?;
            return Ok(0);
        }

        let Some(probe) = self.probe else {
            sink.stop()?;
            return Ok(0);
        };
        if !probe.has_audio {
            return Ok(0);
        }

        sink.start()?;

        let mut total_written: usize = 0;
        for _ in 0..MAX_AUDIO_PUMP_ITERATIONS {
            let avail = sink.available_frames()? as usize;
            if avail == 0 {
                break;
            }

            if self.pending_audio.is_none() {
                if self.audio_eof {
                    break;
                }
                let Some(dec) = self.decoder.as_mut() else {
                    break;
                };
                match dec.next_audio_chunk()? {
                    Some(chunk) => {
                        let channels = chunk.channels as usize;
                        if channels == 0 || chunk.samples.len() < channels {
                            continue;
                        }
                        let usable = (chunk.samples.len() / channels) * channels;
                        let mut samples = chunk.samples;
                        samples.truncate(usable);
                        self.pending_audio = Some(PendingAudio {
                            samples,
                            offset: 0,
                            channels,
                        });
                    }
                    None => {
                        self.audio_eof = true;
                        break;
                    }
                }
            }

            let Some(pending) = self.pending_audio.as_mut() else {
                break;
            };
            let remaining_samples = pending.samples.len().saturating_sub(pending.offset);
            let remaining_frames = remaining_samples / pending.channels;
            let frames_to_write = remaining_frames.min(avail);
            if frames_to_write == 0 {
                self.pending_audio = None;
                continue;
            }

            let end_offset = pending.offset + frames_to_write * pending.channels;
            let written = sink.write_frames(&pending.samples[pending.offset..end_offset])?;
            let consumed_frames = written.min(frames_to_write);
            pending.offset += consumed_frames * pending.channels;
            total_written = total_written.saturating_add(consumed_frames);

            if pending.offset >= pending.samples.len() {
                self.pending_audio = None;
            }
            if written == 0 {
                break;
            }
        }

        Ok(total_written)
    }

    /// Attaches an HTML5 `<track>` ([`TextTrack`]) to this controller and
    /// returns its index.
    pub fn add_text_track(&mut self, track: TextTrack) -> Result<usize> {
        if self.text_tracks.len() >= MAX_TEXT_TRACKS {
            return Err(Error::new(ErrorKind::TooLarge));
        }
        if self.text_tracks.try_reserve(1).is_err() {
            return Err(Error::new(ErrorKind::OutOfMemory));
        }
        let idx = self.text_tracks.len();
        self.text_tracks.push(track);
        Ok(idx)
    }

    /// Read-only slice of all attached text tracks.
    pub fn text_tracks(&self) -> &[TextTrack] {
        &self.text_tracks
    }

    /// Mutable slice of all attached text tracks (for toggling [`TextTrackMode`]
    /// or updating cues asynchronously).
    pub fn text_tracks_mut(&mut self) -> &mut [TextTrack] {
        &mut self.text_tracks
    }

    /// Removes all attached text tracks.
    pub fn clear_text_tracks(&mut self) {
        self.text_tracks.clear();
    }

    /// Returns all active [`WebVttCue`]s at [`Self::current_time`] across all
    /// attached text tracks whose `mode` is [`TextTrackMode::Showing`].
    pub fn active_cues(&self) -> Vec<&WebVttCue> {
        let t = self.current_time;
        if !t.is_finite() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for track in &self.text_tracks {
            if track.mode == TextTrackMode::Showing {
                for cue in &track.cues {
                    if cue.is_active_at(t) {
                        out.push(cue);
                    }
                }
            }
        }
        out
    }

    /// Drains all queued [`MediaEvent`]s since the previous drain.
    pub fn drain_events(&mut self) -> Vec<MediaEvent> {
        std::mem::take(&mut self.events)
    }

    /// Inspects currently queued events without draining them.
    pub fn events(&self) -> &[MediaEvent] {
        &self.events
    }

    /// Returns the single cached [`VideoFrame`], or `None` if no video is loaded
    /// or [`release_frame`] was called.
    pub fn current_frame(&self) -> Option<&VideoFrame> {
        self.current_frame.as_ref()
    }

    /// Heap capacity currently retained by the cached RGBA video frame buffer.
    pub fn frame_bytes_allocated(&self) -> usize {
        self.current_frame
            .as_ref()
            .map_or(0, |f| f.rgba.capacity())
    }

    pub fn ready_state(&self) -> ReadyState {
        self.ready_state
    }

    pub fn network_state(&self) -> NetworkState {
        self.network_state
    }

    pub fn probe(&self) -> Option<&MediaProbe> {
        self.probe.as_ref()
    }

    pub fn duration(&self) -> f64 {
        self.probe.map_or(0.0, |p| p.duration_secs)
    }

    pub fn current_time(&self) -> f64 {
        self.current_time
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    pub fn ended(&self) -> bool {
        self.ended
    }

    pub fn is_playing(&self) -> bool {
        self.decoder.is_some() && !self.paused && !self.ended
    }

    pub fn volume(&self) -> f64 {
        self.volume
    }

    pub fn muted(&self) -> bool {
        self.muted
    }

    /// Effective gain in `[0.0, 1.0]` (`0.0` while muted).
    pub fn effective_volume(&self) -> f64 {
        if self.muted { 0.0 } else { self.volume }
    }

    pub fn loop_enabled(&self) -> bool {
        self.loop_
    }

    pub fn playback_rate(&self) -> f64 {
        self.playback_rate
    }

    /// Intrinsic video width in pixels (useful for CSS replaced-element layout).
    pub fn video_width(&self) -> u32 {
        self.probe.map_or(0, |p| p.video_width)
    }

    /// Intrinsic video height in pixels (useful for CSS replaced-element layout).
    pub fn video_height(&self) -> u32 {
        self.probe.map_or(0, |p| p.video_height)
    }

    /// Read-only access to the underlying [`MediaDecoder`].
    pub fn decoder(&self) -> Option<&MediaDecoder> {
        self.decoder.as_ref()
    }

    /// Mutable access to the underlying [`MediaDecoder`].
    pub fn decoder_mut(&mut self) -> Option<&mut MediaDecoder> {
        self.decoder.as_mut()
    }

    fn rewind_to_start(&mut self) -> Result<()> {
        self.seek_decoder_and_decode(0.0)?;
        self.current_time = 0.0;
        self.ended = false;
        self.frame_released = false;
        Ok(())
    }

    fn seek_decoder_and_decode(&mut self, target_secs: f64) -> Result<()> {
        let Some(probe) = self.probe else {
            return Ok(());
        };
        let Some(dec) = self.decoder.as_mut() else {
            return Ok(());
        };

        dec.seek(target_secs)?;
        self.video_eof = false;
        self.audio_eof = false;
        self.pending_audio = None;
        self.audio_needs_reset = true;

        if !probe.has_video {
            return Ok(());
        }

        // Decode at least one frame at the seek target, advancing past any
        // earlier keyframe frames up to `target_secs`, while keeping only 1
        // frame cached in `self.current_frame`.
        let mut latest: Option<VideoFrame> = None;
        for _ in 0..MAX_PULL_FRAMES_PER_STEP {
            match dec.next_video_frame()? {
                Some(frame) => {
                    let end = frame_end_secs(&frame, probe);
                    latest = Some(frame);
                    if end > target_secs + FRAME_EPSILON_SECS {
                        break;
                    }
                }
                None => {
                    self.video_eof = true;
                    break;
                }
            }
        }
        self.current_frame = latest;
        Ok(())
    }

    fn pull_video_to(&mut self, target_secs: f64, step_delta: f64) -> Result<()> {
        let Some(probe) = self.probe else {
            return Ok(());
        };
        if !probe.has_video {
            return Ok(());
        }

        // If the frame was previously evicted for background compaction, seek
        // directly to `target_secs` so we recover the exact frame cleanly.
        if self.frame_released && self.current_frame.is_none() {
            if probe.seekable {
                self.seek_decoder_and_decode(target_secs)?;
                self.frame_released = false;
                return Ok(());
            }
            self.frame_released = false;
        }

        // Skip decode if the cached frame already covers `target_secs`.
        if let Some(frame) = self.current_frame.as_ref() {
            let end = frame_end_secs(frame, probe);
            if end > target_secs + FRAME_EPSILON_SECS {
                return Ok(());
            }
        }

        if self.video_eof {
            return Ok(());
        }

        // Large forward jumps seek directly instead of decoding hundreds of
        // intermediate frames.
        if step_delta > SEEK_FAST_FORWARD_THRESHOLD_SECS && probe.seekable {
            return self.seek_decoder_and_decode(target_secs);
        }

        let Some(dec) = self.decoder.as_mut() else {
            return Ok(());
        };

        for _ in 0..MAX_PULL_FRAMES_PER_STEP {
            match dec.next_video_frame()? {
                Some(frame) => {
                    let end = frame_end_secs(&frame, probe);
                    self.current_frame = Some(frame);
                    if end > target_secs + FRAME_EPSILON_SECS {
                        break;
                    }
                }
                None => {
                    self.video_eof = true;
                    break;
                }
            }
        }
        Ok(())
    }

    fn push_event(&mut self, event: MediaEvent) {
        if self.events.len() < MAX_QUEUED_EVENTS {
            self.events.push(event);
        }
    }
}

fn clamp_time(secs: f64, duration: f64) -> f64 {
    let non_neg = secs.max(0.0);
    if duration > 0.0 {
        non_neg.min(duration)
    } else {
        non_neg
    }
}

fn frame_end_secs(frame: &VideoFrame, probe: MediaProbe) -> f64 {
    let dur = if frame.duration_secs > 0.0 {
        frame.duration_secs
    } else if probe.fps > 0.0 {
        1.0 / probe.fps
    } else {
        0.0
    };
    frame.pts_secs + dur
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html5_state_discriminants_and_event_cap() {
        assert_eq!(ReadyState::HaveNothing as u8, 0);
        assert_eq!(ReadyState::HaveMetadata as u8, 1);
        assert_eq!(ReadyState::HaveCurrentData as u8, 2);
        assert_eq!(ReadyState::HaveFutureData as u8, 3);
        assert_eq!(ReadyState::HaveEnoughData as u8, 4);

        assert_eq!(NetworkState::Empty as u8, 0);
        assert_eq!(NetworkState::Idle as u8, 1);
        assert_eq!(NetworkState::Loading as u8, 2);
        assert_eq!(NetworkState::NoSource as u8, 3);

        let mut ctrl = MediaController::new();
        for i in 0..(MAX_QUEUED_EVENTS + 100) {
            ctrl.set_muted(i % 2 == 0);
        }
        assert_eq!(ctrl.events().len(), MAX_QUEUED_EVENTS);
        assert_eq!(ctrl.drain_events().len(), MAX_QUEUED_EVENTS);
        assert!(ctrl.events().is_empty());
    }
}
