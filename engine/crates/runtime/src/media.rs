//! `<video>` and `<audio>` for script: `HTMLMediaElement` over
//! `feather-media`.
//!
//! Each media element that loads a resource gets a worker thread (its
//! "player") that fetches the bytes, opens them with Media Foundation and
//! runs the playback clock; the script thread never decodes. The worker
//! reports what happened (metadata, data, time, seeks, the end, errors) in
//! a small shared queue, and keeps only the latest decoded frame in a
//! one-frame slot, so frames nobody looked at are dropped, never queued.
//! It decodes video frames only while someone looks at them (the embedder
//! painting the video, a canvas drawing it) and never while the page is
//! hidden; otherwise just the clock runs.
//!
//! The script side ([`MediaEl`]) owns what script sets (`paused`, `volume`,
//! `muted`, the rates) and queues the events of the media element load
//! algorithm, `play()`, `pause()` and seeking as HTML says; the play
//! promises live in the prelude, settled through [`MediaState::hook`].
//!
//! Not done: sound output (the clock runs, nothing is heard), `srcObject`,
//! blob URLs, text tracks, the `played` / `buffered` ranges beyond the
//! whole resource once it is fetched, and pausing a media element that is
//! removed from its document.

use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use feather_canvas::ImageData;
use feather_dom::{NodeId, atom};
use feather_js::{Args, Cx, JsResult, NativeSpec, Value};
use feather_media::{AudioOutput, AudioSink, MediaController, NullAudioSink, VideoFrame};
use feather_webcore::TaskSource;

use crate::binding::{host, host_opt, this_element, wrap};
use crate::event::TargetKey;
use crate::host::{HostState, Task};
use crate::util::dom_error;

/// The most media elements of a page with a player at once.
const MAX_PLAYERS: usize = 32;
/// The most worker reports waiting for the script thread.
const MAX_UPDATES: usize = 64;
/// How long a look at a video's frame keeps its worker decoding.
const WANTED_MS: u64 = 500;
/// `timeupdate` while playing (HTML: every 15 to 250 ms).
const TIME_UPDATE: Duration = Duration::from_millis(250);

/// `MediaError` codes.
pub(crate) const MEDIA_ERR_SRC_NOT_SUPPORTED: u16 = 4;

const NETWORK_EMPTY: u8 = 0;
const NETWORK_IDLE: u8 = 1;
const NETWORK_LOADING: u8 = 2;
const NETWORK_NO_SOURCE: u8 = 3;

const HAVE_NOTHING: u8 = 0;
const HAVE_METADATA: u8 = 1;
const HAVE_CURRENT_DATA: u8 = 2;
const HAVE_FUTURE_DATA: u8 = 3;
const HAVE_ENOUGH_DATA: u8 = 4;

const TRACK_NONE: u8 = 0;
const TRACK_LOADING: u8 = 1;
const TRACK_LOADED: u8 = 2;
const TRACK_ERROR: u8 = 3;

/// How a play promise settles.
const SETTLE_RESOLVE: i32 = 0;
const SETTLE_ABORT: i32 = 1;
const SETTLE_NOT_SUPPORTED: i32 = 2;

// ----- the worker -----

enum Cmd {
    Play,
    Pause,
    Seek(f64, u32),
    Rate(f64),
    Volume(f64),
    Muted(bool),
    Loop(bool),
    Hidden(bool),
    Wake,
    Stop,
}

#[derive(Clone, Copy, Debug)]
enum Ev {
    Meta,
    Data,
    Time,
    Seeked,
    Looped,
    Ended,
    Error,
}

#[derive(Clone, Copy, Debug)]
struct Update {
    ev: Ev,
    time: f64,
    duration: f64,
    width: u32,
    height: u32,
    /// The last seek the worker had carried out.
    ack: u32,
}

#[derive(Default)]
struct Shared {
    updates: VecDeque<Update>,
    frame: Option<Arc<VideoFrame>>,
    frame_seq: u64,
}

impl Shared {
    fn push(&mut self, u: Update) {
        if self.updates.len() >= MAX_UPDATES {
            // Drop the oldest time report rather than anything that changes state.
            if let Some(i) = self.updates.iter().position(|u| matches!(u.ev, Ev::Time)) {
                self.updates.remove(i);
            } else {
                self.updates.pop_front();
            }
        }
        self.updates.push_back(u);
    }
}

/// Where a worker gets its bytes.
enum Source {
    Bytes(Vec<u8>, Option<String>),
    Fetch(feather_fetch::Fetcher, String),
}

struct Player {
    tx: Sender<Cmd>,
    shared: Arc<Mutex<Shared>>,
    /// When (ms since `start`) someone last looked at a frame.
    wanted: Arc<AtomicU64>,
    /// The worker reported its metadata or failure.
    settled: Arc<AtomicBool>,
    start: Instant,
    seen_frame: u64,
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Stop);
    }
}

impl Player {
    fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }

    fn want_frames(&self) {
        let now = self.start.elapsed().as_millis() as u64;
        let before = self.wanted.swap(now.max(1), Ordering::AcqRel);
        if before == 0 || now.saturating_sub(before) > WANTED_MS / 2 {
            self.send(Cmd::Wake);
        }
    }
}

fn mime_of(url: &str, headers: &[(String, String)]) -> Option<String> {
    if let Some((_, v)) = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-type")) {
        let v = v.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        if !v.is_empty() && v != "application/octet-stream" && v != "text/plain" {
            return Some(v);
        }
    }
    let path = url.split(['?', '#']).next().unwrap_or("");
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    let mime = match ext.as_str() {
        "mp4" | "m4v" => "video/mp4",
        "m4a" => "audio/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "oga" | "ogg" => "audio/ogg",
        "aac" => "audio/aac",
        _ => return None,
    };
    Some(mime.to_string())
}

fn fetch(source: Source) -> Option<(Vec<u8>, Option<String>)> {
    match source {
        Source::Bytes(b, m) => Some((b, m)),
        Source::Fetch(fetcher, url) => {
            let mut request = feather_fetch::FetchRequest::get(&url);
            request.mode = feather_fetch::RequestMode::NoCors;
            let response = fetcher.fetch(&request).ok()?;
            if !(200..300).contains(&response.status) && response.status != 0 {
                return None;
            }
            if response.body.is_empty() || response.body.len() > feather_media::MAX_INPUT_BYTES {
                return None;
            }
            let mime = mime_of(&url, &response.headers);
            Some((response.body, mime))
        }
    }
}

struct Worker {
    shared: Arc<Mutex<Shared>>,
    wanted: Arc<AtomicU64>,
    settled: Arc<AtomicBool>,
    start: Instant,
    controller: MediaController,
    time: f64,
    duration: f64,
    width: u32,
    height: u32,
    has_video: bool,
    has_audio: bool,
    audio_sample_rate: u32,
    audio_channels: u16,
    volume: f64,
    muted: bool,
    audio_sink: Option<Box<dyn AudioSink>>,
    audio_opened: bool,
    seekable: bool,
    playing: bool,
    ended: bool,
    rate: f64,
    looping: bool,
    hidden: bool,
    ack: u32,
    frame_pts: f64,
}

impl Worker {
    fn ensure_audio_sink(&mut self) {
        if !self.has_audio || self.audio_opened {
            return;
        }
        self.audio_opened = true;
        let rate = self.audio_sample_rate.clamp(8_000, 384_000);
        let channels = self.audio_channels.clamp(1, 8);
        match AudioOutput::open(rate, channels) {
            Ok(out) => {
                self.audio_sink = Some(Box::new(out));
            }
            Err(_) => {
                if let Ok(null_sink) = NullAudioSink::new(rate, channels) {
                    self.audio_sink = Some(Box::new(null_sink));
                }
            }
        }
    }

    fn pump_audio(&mut self) {
        if !self.has_audio {
            return;
        }
        if self.playing && !self.ended {
            self.ensure_audio_sink();
            if let Some(sink) = self.audio_sink.as_mut() {
                let _ = self.controller.pump_audio(sink.as_mut());
            }
        } else if let Some(sink) = self.audio_sink.as_mut() {
            let _ = sink.stop();
        }
    }
    fn report(&self, ev: Ev) {
        if let Ok(mut s) = self.shared.lock() {
            s.push(Update {
                ev,
                time: self.time,
                duration: self.duration,
                width: self.width,
                height: self.height,
                ack: self.ack,
            });
        }
    }

    fn wants_frames(&self) -> bool {
        if !self.has_video || self.hidden {
            return false;
        }
        let at = self.wanted.load(Ordering::Acquire);
        let now = self.start.elapsed().as_millis() as u64;
        at != 0 && now.saturating_sub(at) <= WANTED_MS
    }

    /// Publishes the controller's frame if it is a new one.
    fn publish(&mut self) {
        let Some(frame) = self.controller.current_frame() else {
            return;
        };
        if frame.pts_secs == self.frame_pts {
            return;
        }
        self.frame_pts = frame.pts_secs;
        let frame = Arc::new(frame.clone());
        if let Ok(mut s) = self.shared.lock() {
            s.frame = Some(frame);
            s.frame_seq += 1;
        }
    }

    /// Brings the decoded frame to the clock (only while frames are wanted).
    fn sync_frame(&mut self) {
        if !self.wants_frames() {
            return;
        }
        let ct = self.controller.current_time();
        let off = self.time - ct;
        let result = if self.controller.ended() || self.controller.current_frame().is_none() || !(0.0..=0.3).contains(&off) {
            if self.seekable {
                self.controller.seek(self.time)
            } else {
                Ok(())
            }
        } else if off > 0.0 {
            self.controller.advance(off)
        } else {
            Ok(())
        };
        let _ = result;
        self.controller.drain_events();
        self.publish();
    }

    fn drop_frame(&mut self) {
        self.controller.release_frame();
        self.frame_pts = f64::NAN;
        if let Ok(mut s) = self.shared.lock() {
            s.frame = None;
        }
    }

    fn run(mut self, source: Source, rx: Receiver<Cmd>) {
        let loaded = fetch(source).and_then(|(bytes, mime)| self.controller.load_bytes(&bytes, mime.as_deref()).ok());
        self.controller.drain_events();
        let Some(()) = loaded else {
            self.report(Ev::Error);
            self.settled.store(true, Ordering::Release);
            return;
        };
        let Some(probe) = self.controller.probe().copied() else {
            self.report(Ev::Error);
            self.settled.store(true, Ordering::Release);
            return;
        };
        self.has_video = probe.has_video;
        self.has_audio = probe.has_audio;
        self.audio_sample_rate = probe.audio_sample_rate;
        self.audio_channels = u16::try_from(probe.audio_channels).unwrap_or(2);
        self.seekable = probe.seekable;
        self.duration = if probe.duration_secs > 0.0 { probe.duration_secs } else { f64::INFINITY };
        self.width = self.controller.video_width();
        self.height = self.controller.video_height();
        self.controller.set_volume(self.volume);
        self.controller.set_muted(self.muted);
        self.report(Ev::Meta);
        self.settled.store(true, Ordering::Release);
        self.frame_pts = f64::NAN;
        if self.has_video && self.controller.current_frame().is_none() {
            let _ = self.controller.ensure_frame();
            self.controller.drain_events();
        }
        self.publish();
        self.report(Ev::Data);
        let mut last = Instant::now();
        let mut last_time_report = Instant::now();
        loop {
            let wait = if self.playing && !self.ended {
                let frame = if self.wants_frames() {
                    let fps = if probe.fps > 0.0 { probe.fps } else { 30.0 };
                    Duration::from_secs_f64((1.0 / fps).clamp(0.010, 0.040))
                } else if self.has_audio {
                    Duration::from_millis(20)
                } else {
                    TIME_UPDATE
                };
                let to_end = if self.duration.is_finite() && self.rate > 0.0 {
                    Duration::from_secs_f64(((self.duration - self.time) / self.rate).clamp(0.001, 1.0))
                } else {
                    frame
                };
                Some(frame.min(to_end))
            } else if self.wants_frames() {
                Some(Duration::from_millis(WANTED_MS))
            } else {
                None
            };
            let cmd = match wait {
                Some(d) => match rx.recv_timeout(d) {
                    Ok(c) => Some(c),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => {
                        if let Some(sink) = self.audio_sink.as_mut() {
                            let _ = sink.stop();
                        }
                        return;
                    }
                },
                None => match rx.recv() {
                    Ok(c) => Some(c),
                    Err(_) => {
                        if let Some(sink) = self.audio_sink.as_mut() {
                            let _ = sink.stop();
                        }
                        return;
                    }
                },
            };
            let now = Instant::now();
            if self.playing && !self.ended {
                let dt = now.duration_since(last).as_secs_f64();
                self.time += dt * self.rate;
            }
            last = now;
            match cmd {
                Some(Cmd::Stop) => {
                    if let Some(sink) = self.audio_sink.as_mut() {
                        let _ = sink.stop();
                    }
                    return;
                }
                Some(Cmd::Play) => {
                    if self.ended {
                        self.ended = false;
                        self.time = 0.0;
                        if self.seekable {
                            let _ = self.controller.seek(0.0);
                        }
                    }
                    let _ = self.controller.play();
                    self.playing = true;
                    self.pump_audio();
                }
                Some(Cmd::Pause) => {
                    self.playing = false;
                    self.controller.pause();
                    self.pump_audio();
                }
                Some(Cmd::Seek(t, seq)) => {
                    let limit = if self.duration.is_finite() { self.duration } else { f64::MAX };
                    self.time = if t.is_finite() { t.clamp(0.0, limit) } else { 0.0 };
                    self.ended = false;
                    self.ack = seq;
                    if ((self.has_video && !self.hidden) || self.has_audio) && self.seekable {
                        let _ = self.controller.seek(self.time);
                        self.controller.drain_events();
                        if self.has_video && !self.hidden {
                            self.publish();
                        }
                    }
                    self.report(Ev::Seeked);
                }
                Some(Cmd::Rate(r)) => {
                    self.rate = if r.is_finite() { r.clamp(0.0, 16.0) } else { 1.0 };
                }
                Some(Cmd::Volume(v)) => {
                    self.volume = v.clamp(0.0, 1.0);
                    self.controller.set_volume(self.volume);
                }
                Some(Cmd::Muted(m)) => {
                    self.muted = m;
                    self.controller.set_muted(m);
                }
                Some(Cmd::Loop(l)) => self.looping = l,
                Some(Cmd::Hidden(h)) => {
                    self.hidden = h;
                    if h {
                        self.drop_frame();
                    }
                }
                Some(Cmd::Wake) | None => {}
            }
            if self.playing && !self.ended && self.duration.is_finite() && self.time >= self.duration {
                if self.looping && self.duration > 0.0 {
                    self.time %= self.duration;
                    if self.seekable {
                        let _ = self.controller.seek(self.time);
                    }
                    self.report(Ev::Looped);
                } else {
                    self.time = self.duration;
                    self.ended = true;
                    self.playing = false;
                    self.controller.pause();
                    self.pump_audio();
                    self.sync_frame();
                    self.report(Ev::Ended);
                    continue;
                }
            }
            if self.playing && !self.ended {
                self.pump_audio();
            }
            self.sync_frame();
            if self.playing && !self.ended && now.duration_since(last_time_report) >= TIME_UPDATE {
                last_time_report = now;
                self.report(Ev::Time);
            }
        }
    }
}

fn spawn(source: Source) -> Option<Player> {
    let (tx, rx) = mpsc::channel();
    let shared = Arc::new(Mutex::new(Shared::default()));
    let wanted = Arc::new(AtomicU64::new(0));
    let settled = Arc::new(AtomicBool::new(false));
    let start = Instant::now();
    let (s, w, d) = (Arc::clone(&shared), Arc::clone(&wanted), Arc::clone(&settled));
    // The decoder belongs to the thread that makes it.
    let make = move || Worker {
        shared: s,
        wanted: w,
        settled: d,
        start,
        controller: MediaController::new(),
        time: 0.0,
        duration: f64::NAN,
        width: 0,
        height: 0,
        has_video: false,
        has_audio: false,
        audio_sample_rate: 0,
        audio_channels: 0,
        volume: 1.0,
        muted: false,
        audio_sink: None,
        audio_opened: false,
        seekable: false,
        playing: false,
        ended: false,
        rate: 1.0,
        looping: false,
        hidden: false,
        ack: 0,
        frame_pts: f64::NAN,
    };
    std::thread::Builder::new()
        .name("feather-media".into())
        .stack_size(1 << 20)
        .spawn(move || make().run(source, rx))
        .ok()?;
    Some(Player {
        tx,
        shared,
        wanted,
        settled,
        start,
        seen_frame: 0,
    })
}

// ----- the script side -----

#[derive(Clone, Copy, Debug)]
pub(crate) enum MediaJob {
    /// Fire a simple event at the element.
    Fire(&'static str),
    /// Fire `error` at a `<source>` child, then try the next candidate.
    SourceError(NodeId),
    /// Settle the play promises of batches up to this one.
    Settle(i32, u32),
    /// Apply the next worker report.
    Update,
    /// The resource selection algorithm, after the load algorithm.
    Select,
    /// The element left its document: unless it is back, it pauses.
    Removed,
    /// Load and parse a `<track>` child's WebVTT file.
    LoadTrack(NodeId),
}

pub(crate) struct MediaEl {
    /// Bumps with each load: tasks of an older one are dropped.
    load_id: u32,
    network: u8,
    ready: u8,
    paused: bool,
    ended: bool,
    seeking: bool,
    /// A check that it left its document is queued.
    removal_queued: bool,
    /// Its tasks in the event loop: an element with events to fire is
    /// not collected.
    queued: std::cell::Cell<u32>,
    /// It was in a document with a browsing context at the last tree
    /// change.
    connected: bool,
    time: f64,
    duration: f64,
    default_rate: f64,
    rate: f64,
    volume: f64,
    muted: bool,
    preserves_pitch: bool,
    error: Option<u16>,
    width: u32,
    height: u32,
    current_src: String,
    player: Option<Player>,
    inbox: VecDeque<Update>,
    seek_seq: u32,
    autoplaying: bool,
    /// The `<source>` children tried so far (children mode).
    source: Option<NodeId>,
    frame: Option<(u64, Rc<ImageData>)>,
    /// `currentTime` set before there was metadata.
    start_at: f64,
    /// A resource selection is queued.
    selecting: bool,
    /// The batch new play promises join; settling one closes it.
    batch: u32,
}

impl MediaEl {
    fn new(muted: bool) -> MediaEl {
        MediaEl {
            load_id: 1,
            network: NETWORK_EMPTY,
            ready: HAVE_NOTHING,
            paused: true,
            ended: false,
            seeking: false,
            removal_queued: false,
            queued: std::cell::Cell::new(0),
            connected: false,
            time: 0.0,
            duration: f64::NAN,
            default_rate: 1.0,
            rate: 1.0,
            volume: 1.0,
            muted,
            preserves_pitch: true,
            error: None,
            width: 0,
            height: 0,
            current_src: String::new(),
            player: None,
            inbox: VecDeque::new(),
            seek_seq: 0,
            autoplaying: true,
            source: None,
            frame: None,
            start_at: 0.0,
            selecting: false,
            batch: 1,
        }
    }

    /// Events may still come for it (HTML: a media element is not
    /// collected while it is loading, seeking or playing, or has events
    /// queued), so script that kept no reference still hears them.
    fn held(&self) -> bool {
        self.selecting
            || self.queued.get() > 0
            || self.network == NETWORK_LOADING
            || self.seeking
            || !self.inbox.is_empty()
            || (self.player.is_some() && !self.paused && !self.ended)
    }

    /// Closes the current batch of play promises, for a settle.
    fn take(&mut self) -> u32 {
        let b = self.batch;
        self.batch = self.batch.wrapping_add(1);
        b
    }

    /// A worker is busy for it: loading, or the clock running.
    fn active(&self) -> bool {
        !self.inbox.is_empty()
            || self.selecting
            || self.player.as_ref().is_some_and(|p| {
                !p.settled.load(Ordering::Acquire)
                    || self.seeking
                    || (!self.paused && !self.ended)
                    // Reported (settling it) but not taken in yet.
                    || p.shared.lock().is_ok_and(|s| !s.updates.is_empty())
            })
    }
}

#[derive(Default)]
pub(crate) struct MediaState {
    els: HashMap<NodeId, MediaEl>,
    /// The prelude's `settle(element, how)` for play promises.
    pub hook: Option<Value>,
    /// The prelude's `trackHook(op, media, trackEl, payload, time)` for text tracks.
    pub track_hook: Option<Value>,
    /// `<track>` element state: `(readyState, loadedUrl)`.
    pub track_states: HashMap<NodeId, (u8, String)>,
    hidden: bool,
    /// Bumps when a video shows a new frame.
    pub epoch: u64,
    /// Node slots looked at for parser-made media elements.
    scanned: usize,
}

impl MediaState {
    pub(crate) fn active(&self) -> bool {
        self.els.values().any(MediaEl::active)
    }

    /// A media element that is playing is kept alive (HTML: it must not be
    /// collected while it could be heard).
    pub(crate) fn keeps_alive(&self, node: NodeId) -> bool {
        self.els.get(&node).is_some_and(MediaEl::held)
    }

    pub(crate) fn retain(&mut self, keep: &dyn Fn(NodeId) -> bool) {
        self.els.retain(|n, e| keep(*n) || e.held());
        self.track_states.retain(|n, _| keep(*n));
    }

    /// The video elements that have pixels to show.
    pub(crate) fn video_nodes(&self) -> Vec<NodeId> {
        self.els
            .iter()
            .filter(|(_, e)| e.width > 0 && e.player.is_some())
            .map(|(&n, _)| n)
            .collect()
    }

    pub(crate) fn bytes(&self) -> usize {
        self.els
            .values()
            .map(|e| e.frame.as_ref().map_or(0, |(_, f)| f.data().len()))
            .sum()
    }

    pub(crate) fn trace(&self, mark: &mut dyn FnMut(Value)) {
        if let Some(h) = self.hook {
            mark(h);
        }
        if let Some(h) = self.track_hook {
            mark(h);
        }
    }

    /// The page was hidden or shown: hidden pages decode nothing.
    pub(crate) fn set_hidden(&mut self, hidden: bool) {
        if self.hidden == hidden {
            return;
        }
        self.hidden = hidden;
        for e in self.els.values_mut() {
            if hidden {
                e.frame = None;
            }
            if let Some(p) = &e.player {
                p.send(Cmd::Hidden(hidden));
            }
        }
    }
}

fn is_media(h: &HostState, node: NodeId) -> bool {
    h.doc.is_html_element(node, atom::VIDEO) || h.doc.is_html_element(node, atom::AUDIO)
}

fn el(h: &mut HostState, node: NodeId) -> &mut MediaEl {
    let muted = h.doc.attribute(node, atom::MUTED).is_some();
    let connected = !h.media.els.contains_key(&node) && h.in_browsing_context(node);
    h.media.els.entry(node).or_insert_with(|| {
        let mut e = MediaEl::new(muted);
        e.connected = connected;
        e
    })
}

fn post(h: &HostState, node: NodeId, load_id: u32, job: MediaJob) {
    if let Some(e) = h.media.els.get(&node) {
        e.queued.set(e.queued.get().saturating_add(1));
    }
    h.event_loop.post_task(TaskSource::DomManipulation, Task::Media(node, load_id, job));
}

/// Queues a task for the current load (a later `load()` drops it).
fn post_now(h: &mut HostState, node: NodeId, job: MediaJob) {
    let load_id = el(h, node).load_id;
    post(h, node, load_id, job);
}

/// Moves worker reports into tasks; notes new frames.
pub(crate) fn poll(h: &mut HostState) {
    if h.media.els.is_empty() {
        return;
    }
    let mut jobs = Vec::new();
    let mut new_frame = false;
    for (&node, e) in &mut h.media.els {
        let Some(p) = &mut e.player else {
            continue;
        };
        let (updates, seq) = match p.shared.lock() {
            Ok(mut s) => (std::mem::take(&mut s.updates), s.frame_seq),
            Err(_) => continue,
        };
        if seq != p.seen_frame {
            p.seen_frame = seq;
            new_frame = true;
        }
        for u in updates {
            e.inbox.push_back(u);
            jobs.push((node, e.load_id));
        }
    }
    if new_frame {
        h.media.epoch = h.media.epoch.wrapping_add(1);
    }
    for (node, load_id) in jobs {
        post(h, node, load_id, MediaJob::Update);
    }
}

/// Media elements the parser made since the last look: a `src` or
/// `<source>` child starts loading them (HTML: when the element is
/// created with them).
pub(crate) fn scan_new(h: &mut HostState) {
    let count = h.doc.node_count();
    let from = h.media.scanned;
    h.media.scanned = count;
    let mut found = Vec::new();
    let mut tracks = Vec::new();
    for raw in from..count {
        let Some(node) = NodeId::from_raw(raw as u32 + 1) else {
            continue;
        };
        if h.doc.kind(node) == feather_dom::NodeKind::Element {
            if is_media(h, node) && !h.media.els.contains_key(&node) {
                found.push(node);
            } else if h.doc.is_html_element(node, atom::TRACK) {
                tracks.push(node);
            }
        }
    }
    for node in found {
        let has_source = h.doc.attribute(node, atom::SRC).is_some() || source_children(h, node).next().is_some();
        if has_source {
            load(h, node);
        }
    }
    for track in tracks {
        track_inserted(h, track);
    }
}

/// A `<track>` was inserted (or parsed): if it has `default` and a `src`
/// inside a media element, queue loading its WebVTT file.
pub(crate) fn track_inserted(h: &mut HostState, track: NodeId) {
    let Some(parent) = h.doc.parent(track) else {
        return;
    };
    if !is_media(h, parent) {
        return;
    }
    if h.doc.has_attribute(track, atom::DEFAULT) {
        schedule_track_load(h, parent, track);
    }
}

fn schedule_track_load(h: &mut HostState, media_node: NodeId, track: NodeId) {
    let Some(src) = h.doc.attribute(track, atom::SRC).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string) else {
        return;
    };
    let url = crate::util::resolve_url(h, &src).unwrap_or(src);
    if h.media
        .track_states
        .get(&track)
        .is_some_and(|(st, u)| (*st == TRACK_LOADING || *st == TRACK_LOADED) && u == &url)
    {
        return;
    }
    h.media.track_states.insert(track, (TRACK_LOADING, url));
    let _ = el(h, media_node);
    post(h, media_node, 0, MediaJob::LoadTrack(track));
}

fn source_children(h: &HostState, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    h.doc
        .children(node)
        .filter(move |&c| h.doc.is_html_element(c, atom::SOURCE))
}

/// A `<source>` went into a media element: one without a resource starts
/// loading.
pub(crate) fn source_inserted(h: &mut HostState, source: NodeId) {
    let Some(parent) = h.doc.parent(source) else {
        return;
    };
    if !is_media(h, parent) {
        return;
    }
    let network = h.media.els.get(&parent).map_or(NETWORK_EMPTY, |e| e.network);
    if network == NETWORK_EMPTY {
        load(h, parent);
    } else if network == NETWORK_NO_SOURCE && h.media.els.get(&parent).is_some_and(|e| e.player.is_none()) {
        // Waiting for a candidate: try this one.
        let e = el(h, parent);
        e.network = NETWORK_LOADING;
        let load_id = e.load_id;
        try_source(h, parent, Some(source), load_id);
    }
}

/// `src` set or removed, `loop` changed, or `<track>` `src`/`default` changed.
pub(crate) fn attribute_changed(h: &mut HostState, node: NodeId, name: &str) {
    if h.doc.is_html_element(node, atom::TRACK) {
        if (name == "src" || name == "default")
            && let Some(parent) = h.doc.parent(node)
            && is_media(h, parent)
        {
            let active = h.doc.has_attribute(node, atom::DEFAULT)
                || h.media
                    .track_states
                    .get(&node)
                    .is_some_and(|(st, _)| *st != TRACK_NONE);
            if active {
                schedule_track_load(h, parent, node);
            }
        }
        return;
    }
    if !is_media(h, node) {
        return;
    }
    match name {
        "src" => {
            if h.doc.attribute(node, atom::SRC).is_some() {
                load(h, node);
            }
        }
        "loop" => {
            let looping = h.doc.attribute(node, atom::LOOP).is_some();
            if let Some(p) = h.media.els.get(&node).and_then(|e| e.player.as_ref()) {
                p.send(Cmd::Loop(looping));
            }
        }
        _ => {}
    }
}

/// The media element load algorithm.
pub(crate) fn load(h: &mut HostState, node: NodeId) {
    let e = el(h, node);
    e.load_id = e.load_id.wrapping_add(1).max(2);
    let load_id = e.load_id;
    e.player = None;
    e.inbox.clear();
    e.frame = None;
    let mut jobs = Vec::new();
    if matches!(e.network, NETWORK_LOADING | NETWORK_IDLE) {
        jobs.push(MediaJob::Fire("abort"));
    }
    if e.network != NETWORK_EMPTY {
        jobs.push(MediaJob::Fire("emptied"));
        e.network = NETWORK_EMPTY;
        e.ready = HAVE_NOTHING;
        if !e.paused {
            e.paused = true;
        }
        e.seeking = false;
        if e.time != 0.0 {
            e.time = 0.0;
            jobs.push(MediaJob::Fire("timeupdate"));
        }
        if !e.duration.is_nan() {
            e.duration = f64::NAN;
            jobs.push(MediaJob::Fire("durationchange"));
        }
        e.width = 0;
        e.height = 0;
        e.current_src.clear();
    }
    e.start_at = 0.0;
    e.ended = false;
    e.rate = e.default_rate;
    e.error = None;
    e.autoplaying = true;
    e.source = None;
    e.selecting = true;
    // Pending play promises of the old load are rejected.
    jobs.insert(0, MediaJob::Settle(SETTLE_ABORT, e.take()));
    jobs.push(MediaJob::Select);
    for job in jobs {
        post(h, node, load_id, job);
    }
    h.media.epoch = h.media.epoch.wrapping_add(1);
}

/// The resource selection algorithm.
fn select(h: &mut HostState, node: NodeId, load_id: u32) {
    el(h, node).selecting = false;
    let has_src = h.doc.attribute(node, atom::SRC).is_some();
    let first_source = source_children(h, node).next();
    let e = el(h, node);
    e.network = NETWORK_NO_SOURCE;
    if !has_src && first_source.is_none() {
        e.network = NETWORK_EMPTY;
        return;
    }
    e.network = NETWORK_LOADING;
    post(h, node, load_id, MediaJob::Fire("loadstart"));
    if has_src {
        let src = h.doc.attribute(node, atom::SRC).unwrap_or("").to_string();
        let url = if src.is_empty() { None } else { crate::util::resolve_url(h, &src) };
        match url {
            Some(url) => start(h, node, url),
            None => fail(h, node, load_id),
        }
        return;
    }
    try_source(h, node, first_source, load_id);
}

/// Tries `<source>` candidates from `from` on.
fn try_source(h: &mut HostState, node: NodeId, from: Option<NodeId>, load_id: u32) {
    let mut next = from;
    while let Some(s) = next {
        let following = {
            let mut n = h.doc.next_sibling(s);
            while let Some(x) = n {
                if h.doc.is_html_element(x, atom::SOURCE) {
                    break;
                }
                n = h.doc.next_sibling(x);
            }
            n
        };
        let src = h.doc.attribute(s, atom::SRC).map(str::to_string);
        let type_ok = h.doc.attribute(s, atom::TYPE).is_none_or(|t| {
            !matches!(feather_media::can_play_type(t), feather_media::CanPlay::No)
        });
        let url = src.filter(|s| !s.is_empty()).and_then(|s| crate::util::resolve_url(h, &s));
        match url {
            Some(url) if type_ok => {
                el(h, node).source = Some(s);
                start(h, node, url);
                return;
            }
            _ => post(h, node, load_id, MediaJob::SourceError(s)),
        }
        next = following;
    }
    // No candidate left: wait for another `<source>`.
    let e = el(h, node);
    e.source = None;
    e.network = NETWORK_NO_SOURCE;
}

/// The dedicated media source failure steps.
fn fail(h: &mut HostState, node: NodeId, load_id: u32) {
    let e = el(h, node);
    e.error = Some(MEDIA_ERR_SRC_NOT_SUPPORTED);
    e.network = NETWORK_NO_SOURCE;
    e.player = None;
    let upto = e.take();
    post(h, node, load_id, MediaJob::Fire("error"));
    post(h, node, load_id, MediaJob::Settle(SETTLE_NOT_SUPPORTED, upto));
}

fn start(h: &mut HostState, node: NodeId, url: String) {
    let players = h.media.els.values().filter(|e| e.player.is_some()).count();
    let source = if url.starts_with("data:") {
        crate::net::data_url(&url).map(|r| {
            let mime = mime_of("", &r.headers);
            Source::Bytes(r.body, mime)
        })
    } else if url.starts_with("http:") || url.starts_with("https:") || url.starts_with("file:") {
        h.net.fetcher.clone().map(|f| Source::Fetch(f, url.clone()))
    } else {
        None
    };
    let looping = h.doc.attribute(node, atom::LOOP).is_some();
    let hidden = h.media.hidden;
    let e = el(h, node);
    e.current_src = url;
    let load_id = e.load_id;
    let player = if players < MAX_PLAYERS { source.and_then(spawn) } else { None };
    match player {
        Some(p) => {
            if looping {
                p.send(Cmd::Loop(true));
            }
            if hidden {
                p.send(Cmd::Hidden(true));
            }
            if e.rate != 1.0 {
                p.send(Cmd::Rate(e.rate));
            }
            if e.volume != 1.0 {
                p.send(Cmd::Volume(e.volume));
            }
            if e.muted {
                p.send(Cmd::Muted(true));
            }
            e.player = Some(p);
        }
        None => {
            // Cannot start: as if the resource failed.
            e.player = None;
            e.inbox.push_back(Update {
                ev: Ev::Error,
                time: 0.0,
                duration: f64::NAN,
                width: 0,
                height: 0,
                ack: 0,
            });
            post(h, node, load_id, MediaJob::Update);
        }
    }
}

/// Runs a media task.
pub(crate) fn run(cx: &mut Cx<'_>, node: NodeId, load_id: u32, job: MediaJob) -> JsResult<()> {
    let events: Vec<(TargetKey, &'static str)> = {
        let Some(h) = host_opt(cx) else {
            return Ok(());
        };
        let Some(e) = h.media.els.get(&node) else {
            return Ok(());
        };
        e.queued.set(e.queued.get().saturating_sub(1));
        if load_id != 0 && load_id != e.load_id {
            return Ok(());
        }
        match job {
            MediaJob::Fire(name) => vec![(TargetKey::Node(node), name)],
            MediaJob::SourceError(s) => vec![(TargetKey::Node(s), "error")],
            MediaJob::Settle(how, upto) => return settle(cx, node, how, upto),
            MediaJob::Select => {
                select(h, node, load_id);
                return Ok(());
            }
            MediaJob::Update => return apply(cx, node, load_id),
            MediaJob::Removed => {
                if let Some(e) = h.media.els.get_mut(&node) {
                    e.removal_queued = false;
                }
                if !h.in_browsing_context(node) {
                    pause_steps(h, node);
                }
                return Ok(());
            }
            MediaJob::LoadTrack(track) => return run_load_track(cx, node, track),
        }
    };
    for (target, name) in events {
        crate::event::fire(cx, target, name, false, false)?;
    }
    Ok(())
}

fn settle(cx: &mut Cx<'_>, node: NodeId, how: i32, upto: u32) -> JsResult<()> {
    let Some(hook) = host_opt(cx).and_then(|h| h.media.hook) else {
        return Ok(());
    };
    let w = wrap(cx, node);
    let mark = cx.roots_mark();
    cx.root(w);
    let r = cx.call(hook, Value::UNDEFINED, &[w, Value::int(how), Value::number(f64::from(upto))]);
    cx.reset_roots(mark);
    r.map(|_| ())
}

fn current_playback_time(h: &HostState, media_node: NodeId) -> f64 {
    h.media.els.get(&media_node).map_or(0.0, |e| {
        if e.ready == HAVE_NOTHING {
            e.start_at
        } else {
            e.time
        }
    })
}

fn fetch_track_text(h: &mut HostState, url: &str) -> Option<String> {
    if url.starts_with("data:") {
        let resp = crate::net::data_url(url)?;
        return Some(String::from_utf8_lossy(&resp.body).into_owned());
    }
    if let Some(loader) = h.loader.as_mut()
        && let Ok(text) = loader.fetch(url)
    {
        return Some(text);
    }
    if let Some(fetcher) = h.net.fetcher.clone() {
        let mut req = feather_fetch::FetchRequest::get(url);
        req.mode = feather_fetch::RequestMode::NoCors;
        if let Ok(resp) = fetcher.fetch(&req)
            && ((200..300).contains(&resp.status) || resp.status == 0)
        {
            return Some(String::from_utf8_lossy(&resp.body).into_owned());
        }
    }
    None
}

fn cues_to_js_array(cx: &mut Cx<'_>, cues: &[feather_media::WebVttCue]) -> JsResult<Value> {
    let mark = cx.roots_mark();
    let mut vals = Vec::with_capacity(cues.len());
    for c in cues {
        let o = cx.new_object();
        cx.root(Value::object(o));
        let id = cx.string(c.id.as_deref().unwrap_or(""));
        cx.define_value(o, "id", id, feather_js::ATTR_DEFAULT);
        cx.define_value(o, "startTime", Value::number(c.start_secs), feather_js::ATTR_DEFAULT);
        cx.define_value(o, "endTime", Value::number(c.end_secs), feather_js::ATTR_DEFAULT);
        let text = cx.string(&c.text);
        cx.define_value(o, "text", text, feather_js::ATTR_DEFAULT);
        vals.push(Value::object(o));
    }
    let arr = cx.array_from(&vals);
    cx.reset_roots(mark);
    Ok(Value::object(arr))
}

fn notify_track_time(cx: &mut Cx<'_>, media_node: NodeId) -> JsResult<()> {
    let (hook, time) = match host_opt(cx) {
        Some(h) => match h.media.track_hook {
            Some(hook) => (hook, current_playback_time(h, media_node)),
            None => return Ok(()),
        },
        None => return Ok(()),
    };
    let mark = cx.roots_mark();
    let op = cx.string("time");
    cx.root(op);
    let media_val = wrap(cx, media_node);
    cx.root(media_val);
    let res = cx.call(
        hook,
        Value::UNDEFINED,
        &[op, media_val, Value::NULL, Value::NULL, Value::number(time)],
    );
    cx.reset_roots(mark);
    res.map(|_| ())
}

fn run_load_track(cx: &mut Cx<'_>, media_node: NodeId, track: NodeId) -> JsResult<()> {
    let (url, fetched, time, hook) = {
        let Some(h) = host_opt(cx) else {
            return Ok(());
        };
        let Some(src) = h
            .doc
            .attribute(track, atom::SRC)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
        else {
            h.media.track_states.insert(track, (TRACK_ERROR, String::new()));
            return Ok(());
        };
        let url = crate::util::resolve_url(h, &src).unwrap_or(src);
        let text = fetch_track_text(h, &url);
        let time = current_playback_time(h, media_node);
        let hook = h.media.track_hook;
        (url, text, time, hook)
    };
    let parsed = fetched.and_then(|t| feather_media::parse_webvtt(&t).ok());
    match parsed {
        Some(vtt) => {
            if let Some(h) = host_opt(cx) {
                h.media.track_states.insert(track, (TRACK_LOADED, url));
            }
            if let Some(hook) = hook {
                let mark = cx.roots_mark();
                let op = cx.string("loaded");
                cx.root(op);
                let media_val = wrap(cx, media_node);
                cx.root(media_val);
                let track_val = wrap(cx, track);
                cx.root(track_val);
                let cues_val = cues_to_js_array(cx, &vtt.cues)?;
                cx.root(cues_val);
                let r = cx.call(
                    hook,
                    Value::UNDEFINED,
                    &[op, media_val, track_val, cues_val, Value::number(time)],
                );
                cx.reset_roots(mark);
                r?;
            }
            crate::event::fire(cx, TargetKey::Node(track), "load", false, false)?;
        }
        None => {
            if let Some(h) = host_opt(cx) {
                h.media.track_states.insert(track, (TRACK_ERROR, url));
            }
            if let Some(hook) = hook {
                let mark = cx.roots_mark();
                let op = cx.string("error");
                cx.root(op);
                let media_val = wrap(cx, media_node);
                cx.root(media_val);
                let track_val = wrap(cx, track);
                cx.root(track_val);
                let r = cx.call(
                    hook,
                    Value::UNDEFINED,
                    &[op, media_val, track_val, Value::NULL, Value::number(time)],
                );
                cx.reset_roots(mark);
                r?;
            }
            crate::event::fire(cx, TargetKey::Node(track), "error", false, false)?;
        }
    }
    Ok(())
}

enum Step {
    Fire(&'static str),
    SourceFailed(NodeId),
    Ready(u8),
    Settle(i32, u32),
    Paused,
}

/// Applies the next worker report: state, then its events.
fn apply(cx: &mut Cx<'_>, node: NodeId, load_id: u32) -> JsResult<()> {
    let steps = {
        let Some(h) = host_opt(cx) else {
            return Ok(());
        };
        let autoplay = h.doc.attribute(node, atom::AUTOPLAY).is_some();
        let looping = h.doc.attribute(node, atom::LOOP).is_some();
        let hidden = h.media.hidden;
        let Some(e) = h.media.els.get_mut(&node) else {
            return Ok(());
        };
        let Some(u) = e.inbox.pop_front() else {
            return Ok(());
        };
        let current = u.ack >= e.seek_seq;
        let mut steps = Vec::new();
        match u.ev {
            Ev::Error => {
                e.player = None;
                if let Some(s) = e.source.take() {
                    // Children mode: the candidate failed; try the next.
                    steps.push(Step::SourceFailed(s));
                } else {
                    e.error = Some(MEDIA_ERR_SRC_NOT_SUPPORTED);
                    e.network = NETWORK_NO_SOURCE;
                    steps.push(Step::Fire("error"));
                    steps.push(Step::Settle(SETTLE_NOT_SUPPORTED, e.take()));
                }
            }
            Ev::Meta => {
                e.duration = u.duration;
                e.width = u.width;
                e.height = u.height;
                steps.push(Step::Fire("progress"));
                steps.push(Step::Fire("durationchange"));
                if u.width > 0 {
                    steps.push(Step::Fire("resize"));
                }
                steps.push(Step::Ready(HAVE_METADATA));
                steps.push(Step::Fire("loadedmetadata"));
                if e.start_at > 0.0 {
                    let t = e.start_at.min(if u.duration.is_finite() { u.duration } else { f64::MAX });
                    e.start_at = 0.0;
                    e.seek_seq += 1;
                    e.seeking = true;
                    e.time = t;
                    if let Some(p) = &e.player {
                        p.send(Cmd::Seek(t, e.seek_seq));
                    }
                }
            }
            Ev::Data => {
                steps.push(Step::Ready(HAVE_CURRENT_DATA));
                steps.push(Step::Fire("loadeddata"));
                steps.push(Step::Ready(HAVE_FUTURE_DATA));
                steps.push(Step::Fire("canplay"));
                if !e.paused {
                    steps.push(Step::Fire("playing"));
                    steps.push(Step::Settle(SETTLE_RESOLVE, e.take()));
                    if let Some(p) = &e.player {
                        p.send(Cmd::Play);
                    }
                } else if e.autoplaying && autoplay && !hidden {
                    e.autoplaying = false;
                    steps.push(Step::Paused);
                    steps.push(Step::Fire("play"));
                    steps.push(Step::Fire("playing"));
                    steps.push(Step::Settle(SETTLE_RESOLVE, e.take()));
                }
                steps.push(Step::Ready(HAVE_ENOUGH_DATA));
                steps.push(Step::Fire("canplaythrough"));
                e.network = NETWORK_IDLE;
                steps.push(Step::Fire("suspend"));
            }
            Ev::Time => {
                if current && !e.seeking && !e.paused {
                    e.time = u.time;
                    steps.push(Step::Fire("timeupdate"));
                }
            }
            Ev::Seeked => {
                if u.ack == e.seek_seq {
                    e.seeking = false;
                    e.time = u.time;
                    e.ended = false;
                    steps.push(Step::Fire("timeupdate"));
                    steps.push(Step::Fire("seeked"));
                }
            }
            Ev::Looped => {
                if current {
                    e.time = u.time;
                    steps.push(Step::Fire("seeking"));
                    steps.push(Step::Fire("timeupdate"));
                    steps.push(Step::Fire("seeked"));
                }
            }
            Ev::Ended => {
                if current && !looping {
                    e.time = u.time;
                    e.ended = true;
                    steps.push(Step::Fire("timeupdate"));
                    if !e.paused {
                        e.paused = true;
                        steps.push(Step::Fire("pause"));
                        steps.push(Step::Settle(SETTLE_ABORT, e.take()));
                    }
                    steps.push(Step::Fire("ended"));
                }
            }
        }
        steps
    };
    for step in steps {
        if host_opt(cx).and_then(|h| h.media.els.get(&node)).is_none_or(|e| e.load_id != load_id) {
            break;
        }
        match step {
            Step::SourceFailed(s) => {
                crate::event::fire(cx, TargetKey::Node(s), "error", false, false)?;
                let h = host!(cx);
                if h.media.els.get(&node).is_some_and(|e| e.load_id == load_id) {
                    let next = next_source(h, s);
                    try_source(h, node, next, load_id);
                }
            }
            Step::Fire(name) => {
                if matches!(name, "timeupdate" | "seeked" | "loadedmetadata" | "ended") {
                    notify_track_time(cx, node)?;
                }
                crate::event::fire(cx, TargetKey::Node(node), name, false, false)?;
            }
            Step::Ready(r) => {
                if let Some(e) = host_opt(cx).and_then(|h| h.media.els.get_mut(&node)) {
                    e.ready = e.ready.max(r);
                }
            }
            Step::Settle(how, upto) => settle(cx, node, how, upto)?,
            Step::Paused => {
                if let Some(e) = host_opt(cx).and_then(|h| h.media.els.get_mut(&node)) {
                    e.paused = false;
                    if let Some(p) = &e.player {
                        p.send(Cmd::Play);
                    }
                }
            }
        }
    }
    Ok(())
}

fn next_source(h: &HostState, s: NodeId) -> Option<NodeId> {
    let mut n = h.doc.next_sibling(s);
    while let Some(x) = n {
        if h.doc.is_html_element(x, atom::SOURCE) {
            return Some(x);
        }
        n = h.doc.next_sibling(x);
    }
    None
}

/// The frame a video shows now, for the canvas (`drawImage(video)`).
pub(crate) fn video_pixels(h: &mut HostState, node: NodeId) -> Option<Rc<ImageData>> {
    if h.media.hidden {
        return None;
    }
    let e = h.media.els.get_mut(&node)?;
    if e.ready < HAVE_CURRENT_DATA {
        return None;
    }
    let p = e.player.as_ref()?;
    p.want_frames();
    let (frame, seq) = {
        let s = p.shared.lock().ok()?;
        (s.frame.clone(), s.frame_seq)
    };
    if let Some((at, data)) = &e.frame
        && *at == seq
    {
        return Some(Rc::clone(data));
    }
    let frame = frame?;
    let data = Rc::new(ImageData::from_rgba(frame.width, frame.height, frame.rgba.clone()).ok()?);
    e.frame = Some((seq, Rc::clone(&data)));
    Some(data)
}

/// The frame of a video for the embedder (no copy kept here).
pub(crate) fn embedder_frame(h: &HostState, node: NodeId) -> Option<crate::CanvasFrame> {
    if h.media.hidden {
        return None;
    }
    let e = h.media.els.get(&node)?;
    if e.ready < HAVE_CURRENT_DATA {
        return None;
    }
    let p = e.player.as_ref()?;
    p.want_frames();
    let frame = p.shared.lock().ok()?.frame.clone()?;
    Some(crate::CanvasFrame {
        width: frame.width,
        height: frame.height,
        rgba: frame.rgba.clone(),
    })
}

/// The size a video's pixels have (0 by 0 before its metadata).
pub(crate) fn video_size(h: &HostState, node: NodeId) -> (u32, u32) {
    h.media.els.get(&node).map_or((0, 0), |e| (e.width, e.height))
}

// ----- the bindings -----

fn media_el(cx: &mut Cx<'_>, this: Value) -> JsResult<NodeId> {
    let node = this_element(cx, this)?;
    if !is_media(host!(cx), node) {
        return Err(cx.type_error("Illegal invocation"));
    }
    Ok(node)
}

fn read<T>(cx: &mut Cx<'_>, this: Value, f: impl FnOnce(&MediaEl) -> T, default: T) -> JsResult<T> {
    let node = media_el(cx, this)?;
    Ok(host!(cx).media.els.get(&node).map_or(default, f))
}

pub(crate) fn m_current_src(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let s = read(cx, this, |e| e.current_src.clone(), String::new())?;
    Ok(cx.string(&s))
}
pub(crate) fn m_paused(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::boolean(read(cx, this, |e| e.paused, true)?))
}
pub(crate) fn m_ended(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let looping = {
        let node = media_el(cx, this)?;
        host!(cx).doc.attribute(node, atom::LOOP).is_some()
    };
    Ok(Value::boolean(!looping && read(cx, this, |e| e.ended, false)?))
}
pub(crate) fn m_seeking(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::boolean(read(cx, this, |e| e.seeking, false)?))
}
pub(crate) fn m_ready_state(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::int(i32::from(read(cx, this, |e| e.ready, HAVE_NOTHING)?)))
}
pub(crate) fn m_network_state(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::int(i32::from(read(cx, this, |e| e.network, NETWORK_EMPTY)?)))
}
pub(crate) fn m_duration(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::number(read(cx, this, |e| e.duration, f64::NAN)?))
}
/// The error code, or null (the prelude makes the `MediaError`).
pub(crate) fn m_error(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    Ok(match read(cx, this, |e| e.error, None)? {
        Some(code) => Value::int(i32::from(code)),
        None => Value::NULL,
    })
}
pub(crate) fn m_current_time(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::number(read(
        cx,
        this,
        |e| if e.ready == HAVE_NOTHING { e.start_at } else { e.time },
        0.0,
    )?))
}

fn finite_arg(cx: &mut Cx<'_>, args: &Args, what: &str) -> JsResult<f64> {
    let v = args.get(cx, 0);
    let n = cx.to_number(v)?;
    if !n.is_finite() {
        return Err(cx.type_error(&format!(
            "Failed to set the '{what}' property on 'HTMLMediaElement': The provided double value is non-finite."
        )));
    }
    Ok(n)
}

pub(crate) fn m_set_current_time(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = media_el(cx, this)?;
    let t = finite_arg(cx, &args, "currentTime")?;
    seek(host!(cx), node, t);
    notify_track_time(cx, node)?;
    Ok(Value::UNDEFINED)
}

fn seek(h: &mut HostState, node: NodeId, t: f64) {
    let e = el(h, node);
    if e.ready == HAVE_NOTHING {
        e.start_at = t.max(0.0);
        return;
    }
    let limit = if e.duration.is_finite() { e.duration } else { f64::MAX };
    e.time = t.clamp(0.0, limit);
    e.seeking = true;
    e.ended = false;
    e.seek_seq += 1;
    if let Some(p) = &e.player {
        p.send(Cmd::Seek(e.time, e.seek_seq));
    }
    let load_id = e.load_id;
    post(h, node, load_id, MediaJob::Fire("seeking"));
}

pub(crate) fn m_fast_seek(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = media_el(cx, this)?;
    let v = args.get(cx, 0);
    let t = cx.to_number(v)?;
    if !t.is_finite() {
        return Err(cx.type_error("Failed to execute 'fastSeek' on 'HTMLMediaElement': The provided double value is non-finite."));
    }
    seek(host!(cx), node, t);
    notify_track_time(cx, node)?;
    Ok(Value::UNDEFINED)
}

pub(crate) fn m_volume(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::number(read(cx, this, |e| e.volume, 1.0)?))
}
pub(crate) fn m_set_volume(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = media_el(cx, this)?;
    let v = finite_arg(cx, &args, "volume")?;
    if !(0.0..=1.0).contains(&v) {
        return Err(dom_error(
            cx,
            "IndexSizeError",
            &format!("Failed to set the 'volume' property on 'HTMLMediaElement': The volume provided ({v}) is outside the range [0, 1]."),
        ));
    }
    let h = host!(cx);
    let e = el(h, node);
    if e.volume != v {
        e.volume = v;
        if let Some(p) = &e.player {
            p.send(Cmd::Volume(v));
        }
        post_now(h, node, MediaJob::Fire("volumechange"));
    }
    Ok(Value::UNDEFINED)
}
pub(crate) fn m_muted(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = media_el(cx, this)?;
    let h = host!(cx);
    let m = match h.media.els.get(&node) {
        Some(e) => e.muted,
        None => h.doc.attribute(node, atom::MUTED).is_some(),
    };
    Ok(Value::boolean(m))
}
pub(crate) fn m_set_muted(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = media_el(cx, this)?;
    let v = args.get(cx, 0);
    let m = cx.to_boolean(v);
    let h = host!(cx);
    let e = el(h, node);
    if e.muted != m {
        e.muted = m;
        if let Some(p) = &e.player {
            p.send(Cmd::Muted(m));
        }
        post_now(h, node, MediaJob::Fire("volumechange"));
    }
    Ok(Value::UNDEFINED)
}
pub(crate) fn m_rate(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::number(read(cx, this, |e| e.rate, 1.0)?))
}
pub(crate) fn m_set_rate(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = media_el(cx, this)?;
    let r = finite_arg(cx, &args, "playbackRate")?;
    let h = host!(cx);
    let e = el(h, node);
    if e.rate != r {
        e.rate = r;
        if let Some(p) = &e.player {
            p.send(Cmd::Rate(r));
        }
        post_now(h, node, MediaJob::Fire("ratechange"));
    }
    Ok(Value::UNDEFINED)
}
pub(crate) fn m_default_rate(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::number(read(cx, this, |e| e.default_rate, 1.0)?))
}
pub(crate) fn m_set_default_rate(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = media_el(cx, this)?;
    let r = finite_arg(cx, &args, "defaultPlaybackRate")?;
    let h = host!(cx);
    let e = el(h, node);
    if e.default_rate != r {
        e.default_rate = r;
        post_now(h, node, MediaJob::Fire("ratechange"));
    }
    Ok(Value::UNDEFINED)
}
pub(crate) fn m_preserves_pitch(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::boolean(read(cx, this, |e| e.preserves_pitch, true)?))
}
pub(crate) fn m_set_preserves_pitch(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = media_el(cx, this)?;
    let v = args.get(cx, 0);
    let b = cx.to_boolean(v);
    el(host!(cx), node).preserves_pitch = b;
    Ok(Value::UNDEFINED)
}
pub(crate) fn m_video_width(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_element(cx, this)?;
    Ok(Value::number(f64::from(video_size(host!(cx), node).0)))
}
pub(crate) fn m_video_height(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_element(cx, this)?;
    Ok(Value::number(f64::from(video_size(host!(cx), node).1)))
}

/// `play()`'s steps; returns the batch its promise joins, or -1: rejected
/// with `NotSupportedError` now.
pub(crate) fn m_play(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = media_el(cx, this)?;
    let h = host!(cx);
    if el(h, node).error == Some(MEDIA_ERR_SRC_NOT_SUPPORTED) {
        return Ok(Value::int(-1));
    }
    if el(h, node).network == NETWORK_EMPTY {
        load(h, node);
    }
    let looping = h.doc.attribute(node, atom::LOOP).is_some();
    let e = el(h, node);
    if e.ended && !looping {
        e.ended = false;
        e.time = 0.0;
        e.seeking = true;
        e.seek_seq += 1;
        if let Some(p) = &e.player {
            p.send(Cmd::Seek(0.0, e.seek_seq));
        }
        let load_id = e.load_id;
        post(h, node, load_id, MediaJob::Fire("seeking"));
    }
    let e = el(h, node);
    let load_id = e.load_id;
    let ready = e.ready;
    let batch = e.batch;
    let mut jobs = Vec::new();
    if e.paused {
        e.paused = false;
        jobs.push(MediaJob::Fire("play"));
        if ready <= HAVE_CURRENT_DATA {
            jobs.push(MediaJob::Fire("waiting"));
        } else {
            jobs.push(MediaJob::Fire("playing"));
            jobs.push(MediaJob::Settle(SETTLE_RESOLVE, e.take()));
        }
        if ready >= HAVE_FUTURE_DATA
            && let Some(p) = &e.player
        {
            p.send(Cmd::Play);
        }
    } else if ready >= HAVE_FUTURE_DATA {
        jobs.push(MediaJob::Settle(SETTLE_RESOLVE, e.take()));
    }
    e.autoplaying = false;
    for job in jobs {
        post(h, node, load_id, job);
    }
    Ok(Value::number(f64::from(batch)))
}

pub(crate) fn m_pause(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = media_el(cx, this)?;
    let h = host!(cx);
    if el(h, node).network == NETWORK_EMPTY {
        load(h, node);
    }
    pause_steps(h, node);
    Ok(Value::UNDEFINED)
}

/// After a tree change: playing media elements that left their document
/// pause once script is done with it (HTML 4.8.11.3, "removed from a
/// document": await a stable state, then the internal pause steps).
pub(crate) fn after_mutation(h: &mut HostState) {
    if h.media.els.is_empty() {
        return;
    }
    let nodes: Vec<NodeId> = h.media.els.keys().copied().collect();
    for node in nodes {
        let now = h.in_browsing_context(node);
        let Some(e) = h.media.els.get_mut(&node) else {
            continue;
        };
        let removed = e.connected && !now && !e.removal_queued;
        e.connected = now;
        if removed {
            e.removal_queued = true;
            // Whatever load it is in (0: never dropped).
            post(h, node, 0, MediaJob::Removed);
        }
    }
}

/// The internal pause steps.
fn pause_steps(h: &mut HostState, node: NodeId) {
    let e = el(h, node);
    e.removal_queued = false;
    e.autoplaying = false;
    if !e.paused {
        e.paused = true;
        if let Some(p) = &e.player {
            p.send(Cmd::Pause);
        }
        let load_id = e.load_id;
        let upto = e.take();
        post(h, node, load_id, MediaJob::Fire("timeupdate"));
        post(h, node, load_id, MediaJob::Fire("pause"));
        post(h, node, load_id, MediaJob::Settle(SETTLE_ABORT, upto));
    }
}

pub(crate) fn m_load(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = media_el(cx, this)?;
    load(host!(cx), node);
    Ok(Value::UNDEFINED)
}

pub(crate) fn m_can_play_type(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    media_el(cx, this)?;
    let v = args.get(cx, 0);
    let t = cx.to_rust_string(v)?;
    let answer = match feather_media::can_play_type(&t) {
        feather_media::CanPlay::No => "",
        feather_media::CanPlay::Maybe => "maybe",
        feather_media::CanPlay::Probably => "probably",
    };
    Ok(cx.string(answer))
}

pub(crate) fn t_ready_state(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_element(cx, this)?;
    let state = host!(cx)
        .media
        .track_states
        .get(&node)
        .map_or(TRACK_NONE, |(s, _)| *s);
    Ok(Value::int(i32::from(state)))
}

fn n_hook(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let f = args.get(cx, 0);
    if let Some(h) = host_opt(cx)
        && (h.realm_index == 0 || h.media.hook.is_none())
    {
        h.media.hook = Some(f);
    }
    Ok(Value::UNDEFINED)
}

fn n_track_hook(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let f = args.get(cx, 0);
    if let Some(h) = host_opt(cx)
        && (h.realm_index == 0 || h.media.track_hook.is_none())
    {
        h.media.track_hook = Some(f);
    }
    Ok(Value::UNDEFINED)
}

fn n_request_track_load(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let Some(track) = crate::binding::node_of(cx, args.get(cx, 0)) else {
        return Ok(Value::UNDEFINED);
    };
    let h = host!(cx);
    if h.doc.is_html_element(track, atom::TRACK)
        && let Some(parent) = h.doc.parent(track)
        && is_media(h, parent)
    {
        schedule_track_load(h, parent, track);
    }
    Ok(Value::UNDEFINED)
}

fn n_strip_cue_markup(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let text = crate::util::arg_string(cx, &args, 0)?;
    let plain = feather_media::strip_cue_markup(&text);
    Ok(cx.string(&plain))
}

static NATIVES: &[NativeSpec] = &[
    NativeSpec::function("hook", 1, n_hook),
    NativeSpec::function("ranges", 2, n_ranges),
    NativeSpec::function("trackHook", 1, n_track_hook),
    NativeSpec::function("requestTrackLoad", 1, n_request_track_load),
    NativeSpec::function("stripCueMarkup", 1, n_strip_cue_markup),
];

/// `ranges(element, which)`: `buffered` (0), `seekable` (1) or `played`
/// (2) as `[start, end, ...]`.
fn n_ranges(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let el = args.get(cx, 0);
    let which = args.get(cx, 1);
    let list = {
        let node = media_el(cx, el)?;
        let which = which.as_int().unwrap_or(0);
        let h = host!(cx);
        match h.media.els.get(&node) {
            Some(e) if e.ready >= HAVE_METADATA && e.duration.is_finite() => match which {
                2 if e.time > 0.0 || !e.paused => vec![0.0, e.time],
                2 => Vec::new(),
                _ => vec![0.0, e.duration],
            },
            _ => Vec::new(),
        }
    };
    let values: Vec<Value> = list.into_iter().map(Value::number).collect();
    Ok(Value::object(cx.array_from(&values)))
}

pub(crate) fn install(cx: &mut Cx<'_>) {
    let global = cx.global_object();
    let o = cx.new_object();
    cx.define_functions(o, NATIVES);
    cx.define_value(global, "__featherMedia", Value::object(o), feather_js::ATTR_HIDDEN);
}
