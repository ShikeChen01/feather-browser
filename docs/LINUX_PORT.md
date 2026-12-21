# Linux & macOS Native Engine Architecture (`--engine feather`)

Feather's 28-crate pure-Rust headless browser engine (`--engine feather --headless`) and official **37-tool** MCP server ([`docs/MCP.md`](MCP.md) / [`mcp/`](../mcp/), verified by 44 automated smoke checks) run natively across **Linux (x64 / arm64), Docker containers, macOS (arm64 / x64), and Windows** at ~15 MB/tab with zero Chromium dependency and zero added third-party Cargo runtime crates.

---

## Architecture Overview (All 28 Engine Crates)

Every platform-specific call in `engine/` is isolated inside **8 thin OS-leaf crates**, leaving all **20 core engine crates** `#![forbid(unsafe_code)]` pure Rust shared verbatim across Windows, Linux, and macOS:

- **11 zero-OS-dependency core crates:** `feather-bigint`, `feather-css`, `feather-date`, `feather-dom`, `feather-forms`, `feather-html`, `feather-regexp`, `feather-style`, `feather-url`, `feather-webcore`, `feather-xml`.
- **9 safe-Rust platform-layered crates:** `feather-cdp`, `feather-security`, `feather-js`, `feather-fetch`, `feather-canvas`, `feather-layout`, `feather-svg`, `feather-runtime`, `feather-reftest`.
- **8 thin OS-leaf crates (shipped on Windows, Linux, and macOS):**

---

## Completed Native Linux & macOS OS-Leaf Backends

### 1. Crypto, Encoding & ICU (`wincrypto`, `encoding`, `icu`)

1. **`engine/crates/wincrypto`**
   - **Linux:** Dynamically resolves OpenSSL EVP SHA-1/SHA-256/SHA-384/SHA-512 from `libcrypto.so.3` / `libcrypto.so.1.1` / `libcrypto.so` via `dlopen`, paired with `getrandom(2)` (with `/dev/urandom` fallback on `ENOSYS`).
   - **macOS:** Binds CommonCrypto (`CC_SHA*` and `CCRandomGenerateBytes`) from `libSystem`.
   - **Windows:** Windows CNG (`bcrypt.dll`).
2. **`engine/crates/encoding`**
   - **Linux & macOS:** `src/os.rs` uses POSIX `iconv_open` / `iconv` for all legacy multi-byte CJK code pages; UTF-8, UTF-16, sniffing, and single-byte tables run in portable safe Rust.
   - **Windows:** `kernel32::MultiByteToWideChar` in `src/os.rs`.
3. **`engine/crates/icu`**
   - **Linux:** Dynamically loads system `libicuuc.so*` and matching `libicui18n.so*` via `dlopen`, auto-detecting the symbol version suffix (`""` or `"_NN"`).
   - **macOS:** Dynamically loads `/usr/lib/libicucore.A.dylib` via `dlopen`.
   - **Windows:** Loads System32 `icu.dll`.

### 2. Networking (`net`)

4. **`engine/crates/net`**
   - **Linux & macOS:** Dynamically loads system `libcurl` (`libcurl.so.4` on Linux, `/usr/lib/libcurl.4.dylib` on macOS) via `dlopen` with `CURLM` multi handles, `curl_multi_poll` + `curl_multi_wakeup` in-flight cancellation, manual redirect control (`Redirects::Manual`), streaming backpressure, system root certs, HTTP/2, gzip/deflate, plus a native POSIX/TLS RFC 6455 WebSocket client (`src/unix_ws.rs`).
   - **Windows:** WinHTTP HTTP/HTTPS and WebSocket backend.

### 3. Headless 2D Graphics & Media (`media`, `gfx`)

5. **`engine/crates/media`**
   - **Linux & macOS:** Pure-Rust WAV/PCM decoder and headless `NullAudioSink` / `MemoryAudioSink` audio backend alongside portable W3C WebVTT `<track>` parsing and HTML5 `MediaController`.
   - **Windows:** Windows Media Foundation + WASAPI audio output.
6. **`engine/crates/gfx`**
   - **Linux:** Headless 2D C++20 backend (`native/unix_linux.cpp`) using `dlopen` over system Cairo (`libcairo.so.2`), FreeType (`libfreetype.so.6`), Fontconfig (`libfontconfig.so.1`), HarfBuzz (`libharfbuzz.so.0`), libjpeg (`libjpeg.so.8`), libwebp (`libwebp.so.7`), and zlib — zero `-dev` headers and zero X11/Wayland display server required.
   - **macOS:** Native Objective-C++ CoreGraphics, CoreText, and ImageIO headless backend.
   - **Windows:** Direct2D, DirectWrite, and WIC backend.

### 4. OS Sandbox, Headless Worker & Shell Integration (`sandbox`, `viewer`, `src/unix_host.rs`)

7. **`engine/crates/sandbox`**
   - **Linux:** `native/sandbox_unix.cpp` enforces `seccomp-bpf` syscall filtering (blocking dynamic `PROT_EXEC` RWX allocations, child process creation, and direct network sockets), namespaces, `PR_SET_NO_NEW_PRIVS`, `PR_SET_PDEATHSIG(SIGKILL)`, `RLIMIT_AS` memory caps, strict FD allow-list inheritance, framed anonymous IPC pipes, and `memfd_create` zero-copy RGBA shared framebuffers (`SharedFrameSlot`).
   - **macOS:** Seatbelt (`sandbox_init`) profile enforcement, `RLIMIT_AS`, explicit FD allow-list, framed IPC pipes, and POSIX shared memory framebuffers.
   - **Windows:** AppContainer + Low-IL restricted token + private desktop + Win32k lockdown + ACG + Job Object.
8. **`engine/crates/viewer` & `src/unix_host.rs`**
   - Headless broker, `--content-worker`, full Chromium-aligned CDP server (including `Fetch.*` interception, `Emulation.*` overrides, `Runtime.callFunctionOn`/`awaitPromise`, `DOM.setFileInputFiles`, `Page.setDocumentContent`, and zero-dependency `Page.printToPDF`), POSIX `file://` URL handling, and native process memory reporting (`/proc/self/smaps_rollup` + `/proc/self/status` on Linux; `proc_pidinfo` + Mach task info on macOS).
   - `src/unix_host.rs` wires `--engine feather --headless` (plus `--worker-exe`, `--remote-debugging-port`, `--remote-allow-origins`, `--data-dir`, and built-in 4,805-domain blocklist) directly into the cross-platform `feather` CLI.

---

## Linux Runtime Libraries

Because Linux OS-leaf crates use `dlopen`, building and running `--engine feather --headless` on Ubuntu/Debian requires only standard runtime shared libraries (no X11/Wayland server):

```bash
sudo apt-get update
sudo apt-get install -y --no-install-recommends \
  libicu-dev \
  libcurl4 \
  libcairo2 \
  libfreetype6 \
  libfontconfig1 \
  libharfbuzz0b \
  libjpeg-turbo8 \
  libwebp7 \
  fonts-dejavu-core
```

On macOS, every required library (`libSystem` CommonCrypto, `libicucore`, `libcurl`, CoreGraphics, CoreText, ImageIO, Seatbelt) ships pre-installed with the operating system.

---

## Running & Verifying on Linux and macOS

```bash
# Build release binaries
cargo build --release --manifest-path engine/Cargo.toml -p feather-viewer
cargo build --release

# Launch pure-Rust headless engine over CDP
./target/release/feather --engine feather --headless --remote-debugging-port 9222

# Run native engine test suite
cd engine
cargo build -p feather-sandbox --example sandbox_probe
cargo test \
  -p feather-wincrypto -p feather-icu -p feather-net -p feather-fetch \
  -p feather-cdp -p feather-security -p feather-media -p feather-svg \
  -p feather-sandbox -p feather-runtime -p feather-viewer
cargo test -p feather-encoding --lib
cargo test -p feather-canvas --lib --test canvas_suite
cargo test -p feather-gfx --lib --test deferred --test l5b --test layers --test pixels --test scaled
```

See [`docs/MCP.md`](MCP.md) for the official 37-tool MCP server guide, and [`CONTRIBUTING.md`](../CONTRIBUTING.md) for commit, testing, and Rule-of-2 security guidelines.
