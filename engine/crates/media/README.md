# `feather-media`

HTML5 `<audio>` and `<video>` media decoding and playback state controller for the Feather browser engine, backed by Windows Media Foundation (WMF).

## Architecture

- **Native WMF Layer (`native/feather_media.h`, `native/wmf.cpp`, `build.rs`):**
  - Thin RAII C++20 wrapper over `IMFSourceReader` compiled at `/W4` with zero warnings and zero third-party media libraries (`cc = "1"` is the sole build dependency).
  - `mfplat.dll`, `mfreadwrite.dll` and `shlwapi.dll` are loaded on first use (`LoadLibraryExW` from System32, entry points looked up once), not linked: a process that plays no media never maps them, so the viewer's idle memory is what it was without this crate.
  - Thread-safe, mutex-serialized reference-counted `MFStartup(MF_VERSION)` / `MFShutdown()` lifecycle paired with per-decoder COM initialization (`COINIT_MULTITHREADED`, gracefully accepting `RPC_E_CHANGED_MODE` on existing STA UI threads).
  - Zero-disk in-memory opening via `SHCreateMemStream` + `MFCreateMFByteStreamOnStream` with `MF_BYTESTREAM_CONTENT_TYPE` and `MF_BYTESTREAM_ORIGIN_NAME` hints (auto-derived from MIME hints or container magic-byte sniffing), plus local file opening (`open_file`, rejecting network URLs).
  - Strict pre-decode validation of native video dimensions (`<= 4096×4096`), audio channels (`<= 32`), sample rates (`<= 384 kHz`), input length (`<= 64 MiB` for in-memory buffers), and audio chunk size (`<= 4M` samples).
  - Video decoding via `MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING` into top-down RGBA8 (alpha forced to `0xFF`), handling both positive and negative strides (`IMF2DBuffer2::Lock2DSize` + `MF_MT_DEFAULT_STRIDE` fallback).
  - Audio decoding into interleaved 32-bit IEEE float PCM (`MFAudioFormat_Float` with 16/8/24/32-bit `MFAudioFormat_PCM` fallback).
  - Single-pass copy directly into Rust-owned `Vec<u8>` / `Vec<f32>` buffers pre-reserved with `try_reserve_exact`.

- **Pure-Rust HTML5 Layer (`src/mime.rs`, `src/element.rs`):**
  - `#![deny(unsafe_code)]` crate-wide (with `#[allow(unsafe_code)]` isolated strictly to `src/ffi.rs` and `src/wmf.rs`).
  - `can_play_type(&str) -> CanPlay` implementing RFC 2045/6381 MIME + `codecs="..."` parsing aligned with WMF's native codecs.
  - `MediaController` implementing `ReadyState`, `NetworkState`, `MediaEvent`, playback clock (`play`, `pause`, `seek`, `advance`, `set_volume`, `set_muted`, `set_loop`, `set_playback_rate`), single-frame `VideoFrame` residency, and `release_frame()` / `ensure_frame()` for background-tab memory compaction.

## In pages

`feather-runtime` (`src/media.rs`) gives each `<video>` / `<audio>` that loads a resource a worker thread that owns its `MediaController` (the decoder stays on the thread that made it): it fetches the bytes, opens them, keeps the playback clock, and drives the controller only while someone looks at the frames, so an off-screen video or a hidden page decodes nothing and only the clock runs. The latest frame sits in a one-frame slot (older ones are dropped, never queued).

`can_play_type` follows WHATWG MIME Sniffing for parameters: one without `=` or with an empty value is skipped (`video/mp4;codecs` is `maybe`). WebM (`video/webm`, `audio/webm`) is `maybe`, and `probably` with `vp8`, `vp9` (`vp9.*`, `vp09.*`), `opus` or `vorbis`: Media Foundation's WebM source, which Windows 10 and 11 have with the Web Media Extensions.

## Verification

Run from `engine/` (serialized on low-memory hosts):

```powershell
cargo clippy -p feather-media --all-targets --target-dir target/media -j 1 -- -D warnings
cargo test -p feather-media --target-dir target/media -j 1 -- --test-threads=2
```

Verified live on Windows against Windows Media Foundation (`mfplat` / `mfreadwrite`):
- `cargo clippy -p feather-media --all-targets --target-dir target/media -j 1 -- -D warnings`: **0 Rust warnings, 0 MSVC `/W4` C++ warnings**.
- `cargo test -p feather-media --target-dir target/media -j 1 -- --test-threads=2`: **13 passed, 0 failed** (2 unit tests + 11 live WMF integration/hostile tests covering stereo/mono PCM WAV decode + seek + `open_file`, 24-bit & 32-bit bottom-up/top-down & odd-width RGB AVI decode + orientation + seek, `MediaController` lifecycle/events/looping/`release_frame`, `can_play_type` HTML5 matrix, STA COM coexistence, multi-thread WMF concurrency, and hostile/oversized/truncated inputs).

## Not done yet

- Hardware audio playback sink (WASAPI output mixing from `AudioChunk`).
- Streaming/progressive network `IMFByteStream` backed by `feather-net` (currently full in-memory buffer or local file).
- `<video>` painting in `crates/layout` (the box does not ask for its frame yet); `feather-runtime` drives the controller (see In pages) and the viewer has the frames.
- Encrypted Media Extensions (EME), Media Source Extensions (MSE), and WebVTT text tracks.
