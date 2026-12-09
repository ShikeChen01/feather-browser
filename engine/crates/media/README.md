# `feather-media`

HTML5 `<audio>` and `<video>` media decoding, native Windows WASAPI audio playback, W3C WebVTT `<track>` subtitle parsing, and playback state controller for the Feather browser engine, backed by Windows Media Foundation (WMF) and WASAPI.

## Architecture

- **Native WMF Layer (`native/feather_media.h`, `native/fm_internal.h`, `native/wmf.cpp`, `build.rs`):**
  - Thin RAII C++20 wrapper over `IMFSourceReader` compiled at `/W4` with zero warnings and zero third-party media libraries (`cc = "1"` is the sole build dependency).
  - `mfplat.dll`, `mfreadwrite.dll` and `shlwapi.dll` are loaded on first use (`LoadLibraryExW` from System32, entry points looked up once), not linked: a process that plays no media never maps them, so the viewer's idle memory is what it was without this crate.
  - Thread-safe, mutex-serialized reference-counted `MFStartup(MF_VERSION)` / `MFShutdown()` lifecycle paired with per-decoder COM initialization (`COINIT_MULTITHREADED`, gracefully accepting `RPC_E_CHANGED_MODE` on existing STA UI threads).
  - Zero-disk in-memory opening via `SHCreateMemStream` + `MFCreateMFByteStreamOnStream` with `MF_BYTESTREAM_CONTENT_TYPE` and `MF_BYTESTREAM_ORIGIN_NAME` hints (auto-derived from MIME hints or container magic-byte sniffing), plus local file opening (`open_file`, rejecting network URLs).
  - Strict pre-decode validation of native video dimensions (`<= 4096×4096`), audio channels (`<= 32`), sample rates (`<= 384 kHz`), input length (`<= 64 MiB` for in-memory buffers), and audio chunk size (`<= 4M` samples).
  - Video decoding via `MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING` into top-down RGBA8 (alpha forced to `0xFF`), handling both positive and negative strides (`IMF2DBuffer2::Lock2DSize` + `MF_MT_DEFAULT_STRIDE` fallback).
  - Audio decoding into interleaved 32-bit IEEE float PCM (`MFAudioFormat_Float` with 16/8/24/32-bit `MFAudioFormat_PCM` fallback).
  - Single-pass copy directly into Rust-owned `Vec<u8>` / `Vec<f32>` buffers pre-reserved with `try_reserve_exact`.

- **Native WASAPI Audio Output & `AudioSink` Layer (`native/wasapi.cpp`, `src/audio.rs`):**
  - Thin RAII C++20 wrapper over Windows Core Audio (`IMMDeviceEnumerator::GetDefaultAudioEndpoint(eRender, eConsole, ...)`, `IAudioClient`, `IAudioRenderClient`, `ISimpleAudioVolume`), instantiated via COM (`ole32`, no extra static DLL links) and compiled at `/W4` with zero warnings.
  - Initializes a shared-mode ~100 ms 32-bit IEEE float PCM stream (`WAVEFORMATEX` / `WAVEFORMATEXTENSIBLE`) with `AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY` so Windows natively resamples (`8_000..=384_000` Hz) and mixes (`1..=8` channels).
  - Non-blocking `write_frames()` sanitizes `NaN`/`±Inf` samples to `0.0` and clamps finite samples to `[-1.0, 1.0]` before handing them to WASAPI.
  - Graceful headless / sandbox / disconnected-device handling: `ERROR_NOT_FOUND`, `E_ACCESSDENIED`, `AUDCLNT_E_DEVICE_INVALIDATED`, `AUDCLNT_E_SERVICE_NOT_RUNNING`, etc. return `ErrorKind::AudioUnavailable` without panicking.
  - Safe Rust `AudioSink` trait (`start`, `stop`, `reset`, `set_volume`, `available_frames`, `write_frames`) implemented by `AudioOutput` (live WASAPI), `NullAudioSink` (headless/sandbox no-op sink), and `MemoryAudioSink` (bounded deterministic capture sink for testing).

- **Pure-Rust W3C WebVTT `<track>` Layer (`src/vtt.rs`):**
  - Strictly `#![forbid(unsafe_code)]`, panic-free, bounded memory (`MAX_VTT_BYTES = 8 MiB`, `MAX_VTT_CUES = 100_000`).
  - `parse_webvtt(&str) -> Result<WebVttTrack>` supports UTF-8 BOM, `\r\n`/`\r`/`\n` normalization, mandatory `WEBVTT` header + optional header metadata, skips `NOTE` / `STYLE` / `REGION` blocks, parses optional cue IDs, `HH:MM:SS.mmm` (hours >= 2 digits) and `MM:SS.mmm` timestamps (`MM < 60`, `SS < 60`, 3-digit millis, `end >= start`), cue settings (`vertical`, `line`, `position`, `size`, `align`, `region`), and multi-line cue payloads.
  - `WebVttCue::plain_text()` strips WebVTT markup tags (`<b>`, `<i>`, `<u>`, `<c.cls>`, `<v Speaker>`, `<00:01.000>`, etc.) and unescapes WebVTT character references (`&amp;`, `&lt;`, `&gt;`, `&nbsp;`, `&lrm;`, `&rlm;`).
  - `TextTrack` (`TextTrackKind`, `TextTrackMode`, `cues`) attaches to `MediaController` (`add_text_track`, `text_tracks`, `text_tracks_mut`, `clear_text_tracks`, `active_cues()` returning cues at `current_time` for `Showing` tracks).

- **Pure-Rust HTML5 Layer (`src/mime.rs`, `src/element.rs`):**
  - `#![deny(unsafe_code)]` crate-wide (with `#[allow(unsafe_code)]` isolated strictly to `src/ffi.rs`, `src/wmf.rs`, and `src/audio.rs`).
  - `can_play_type(&str) -> CanPlay` implementing RFC 2045/6381 MIME + `codecs="..."` parsing aligned with WMF's native codecs.
  - `MediaController` implementing `ReadyState`, `NetworkState`, `MediaEvent`, playback clock (`play`, `pause`, `seek`, `advance`, `set_volume`, `set_muted`, `set_loop`, `set_playback_rate`), single-frame `VideoFrame` residency, `release_frame()` / `ensure_frame()` for background-tab memory compaction, `pump_audio(&mut dyn AudioSink)` with partial-chunk buffering and seek flush, and attached `TextTrack` cue lookup.

## In pages

`feather-runtime` (`src/media.rs`) gives each `<video>` / `<audio>` that loads a resource a worker thread that owns its `MediaController` (the decoder stays on the thread that made it): it fetches the bytes, opens them, keeps the playback clock, and drives the controller only while someone looks at the frames, so an off-screen video or a hidden page decodes nothing and only the clock runs. The latest frame sits in a one-frame slot (older ones are dropped, never queued).

`can_play_type` follows WHATWG MIME Sniffing for parameters: one without `=` or with an empty value is skipped (`video/mp4;codecs` is `maybe`). WebM (`video/webm`, `audio/webm`) is `maybe`, and `probably` with `vp8`, `vp9` (`vp9.*`, `vp09.*`), `opus` or `vorbis`: Media Foundation's WebM source, which Windows 10 and 11 have with the Web Media Extensions.

## Verification

Run from `engine/` (serialized on low-memory hosts):

```powershell
cargo clippy -p feather-media --all-targets --target-dir target/media -j 1 -- -D warnings
cargo test -p feather-media --target-dir target/media -j 1 -- --test-threads=2
```

Verified live on Windows against Windows Media Foundation (`mfplat` / `mfreadwrite`) and Windows WASAPI (`IMMDeviceEnumerator` / `IAudioClient` / `IAudioRenderClient` / `ISimpleAudioVolume`):
- `cargo clippy -p feather-media --all-targets --target-dir target/media -j 1 -- -D warnings`: **0 Rust warnings, 0 MSVC `/W4` C++ warnings**.
- `cargo test -p feather-media --target-dir target/media -j 1 -- --test-threads=2`: **28 passed, 0 failed** (2 unit tests + 12 live WMF tests + 14 WASAPI/AudioSink/WebVTT/`<track>` integration tests, including live muted 44.1 kHz stereo and 22.05 kHz mono-resampled WASAPI endpoint verification, STA coexistence, WAV-to-`MemoryAudioSink` volume/mute/pause/seek/backpressure pumping, and WebVTT/hostile input coverage).

## Not done yet

- Streaming/progressive network `IMFByteStream` backed by `feather-net` (currently full in-memory buffer or local file).
- Wiring `AudioOutput` / `MediaController::pump_audio` and `<track>` DOM elements into `feather-runtime` (`W5`) and `<video>` / caption painting in `crates/layout`.
- Encrypted Media Extensions (EME) and Media Source Extensions (MSE).
