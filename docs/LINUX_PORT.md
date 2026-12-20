# Linux & macOS Native Engine Port Roadmap (`--engine feather`)

**Goal:** Run Feather's pure-Rust headless browser engine (`--engine feather --headless`) and official 31-tool MCP server (`mcp/`) natively on **Linux (x64 / arm64), Docker containers, and macOS** at ~15 MB/tab with zero Chromium dependency — sharing `#[cfg(unix)]` backends across Milestones 1–3.

> **Current status:** Feather's **Compatibility Host** (`src/unix_host.rs`) already runs natively on Linux and macOS (wrapping system Chromium with Feather's memory flags, 4,805-domain PAC blocker, and RAM watchdog). The **28-crate pure-Rust engine** (`engine/`) currently builds and runs on Windows only because 8 thin leaf crates bind to Win32 APIs.

---

## Why Linux Comes First

Most AI agent fleets, CI pipelines, eval harnesses, and sandboxed coding environments run on **Linux** (often inside Docker containers). Bringing Feather's ~15 MB/tab sandboxed Rust engine + MCP server natively to Linux unlocks dense multi-agent browsing on commodity cloud VMs and makes it effortless for Linux/macOS Rust developers to contribute to the core engine.

---

## Crate Portability Audit (All 28 Engine Crates)

Directly from `cargo metadata --no-deps --manifest-path engine/Cargo.toml`:

### 1. Already Portable Today — Zero OS Dependencies (11 Crates)

These crates are `#![forbid(unsafe_code)]` and depend only on `std` and each other. They can be built and tested on Linux and macOS **right now**:

`feather-bigint` · `feather-css` · `feather-date` · `feather-dom` · `feather-forms` · `feather-html` · `feather-regexp` · `feather-style` · `feather-url` · `feather-webcore` · `feather-xml`

```bash
cd engine
cargo test \
  -p feather-bigint -p feather-css -p feather-date -p feather-dom \
  -p feather-forms -p feather-html -p feather-regexp -p feather-style \
  -p feather-url -p feather-webcore -p feather-xml
```

### 2. Pure Safe Rust Blocked Only by Leaf Crates (9 Crates)

These crates are also `#![forbid(unsafe_code)]`, with zero Win32 code of their own — they become Linux- and macOS-compatible automatically as soon as the leaf crates below gain `#[cfg(unix)]` / `#[cfg(target_os = "linux")]` / `#[cfg(target_os = "macos")]` backends:

| Crate | Blocked Only By |
| --- | --- |
| `feather-cdp` | `feather-wincrypto` |
| `feather-security` | `feather-wincrypto` |
| `feather-js` *(52,860/53,801 `test262`!)* | `feather-icu` |
| `feather-fetch` | `feather-net`, `feather-security` |
| `feather-canvas` | `feather-gfx` |
| `feather-layout` | `feather-gfx` |
| `feather-svg` | `feather-gfx`, `feather-canvas` |
| `feather-runtime` | `feather-encoding`, `feather-fetch`, `feather-gfx`, `feather-js`, `feather-media`, `feather-security`, `feather-wincrypto` |
| `feather-reftest` | `feather-gfx`, `feather-net`, `feather-viewer` |

### 3. The 8 OS-Leaf Crates to Port (Concrete Milestones)

Every Windows dependency in `engine/` lives inside these 8 leaf crates. Because headless agent browsing does **not** need a desktop GUI window or audio/video playback on Day 1, the port breaks cleanly into **four independent milestones**:

---

#### Milestone 1 — Crypto, Encoding & ICU *(Unlocks `feather-js`, `feather-cdp`, `feather-security` on Linux!)*

1. **`engine/crates/wincrypto`** *(~287 LOC)*
   - **Today:** Wraps Windows CNG (`bcrypt.dll`) for SHA-1 / SHA-256 / SHA-384 / SHA-512 and CSPRNG bytes.
   - **Linux backend:** Add `#[cfg(unix)]` implementation using OS CSPRNG (`getrandom` syscall / `/dev/urandom`) and SHA digests (via OpenSSL `libcrypto` or compact audited SHA implementation) while keeping the existing Rust API intact.
   - **Unlocks:** `feather-cdp` and `feather-security` tests passing on Linux.
2. **`engine/crates/encoding`** *(only `src/os.rs` — ~58 LOC!)*
   - **Today:** Calls `kernel32::MultiByteToWideChar` solely for legacy CJK multi-byte code pages; all single-byte tables and UTF-8/UTF-16 live in portable Rust.
   - **Linux backend:** Add `#[cfg(unix)]` backend in `src/os.rs` over glibc/POSIX `iconv_open` / `iconv` (or clean `#[cfg]` fallback) passing the WHATWG encoding tests.
3. **`engine/crates/icu`**
   - **Today:** Loads Windows System32 `icu.dll` for IANA time zones and ECMA-402 `Intl` primitives.
   - **Linux backend:** Bind system `libicu` (`libicuuc` / `libicui18n`) via `dlopen` (or a clean `icu4x` feature gate) with a graceful UTC/fallback build mode so `feather-js` compiles and runs `test262` on Linux!
   - **Unlocks:** Running the full **53,801-test `test262` suite** natively on Linux CI.

---

#### Milestone 2 — Networking *(Unlocks `feather-fetch` on Linux!)*

4. **`engine/crates/net`**
   - **Today:** Blocking HTTP/HTTPS + WebSocket client over WinHTTP (relying on the OS for TLS, cert store, proxies, HTTP/2, and decompression).
   - **Linux backend:** Add `#[cfg(unix)]` backend implementing the same `feather_net::Client` and `WebSocket` API (e.g., `libcurl` system binding or `rustls` + system root certs) supporting manual redirects (`Redirects::Manual`), streaming headers, cancellation, gzip/deflate, and WebSockets.
   - **Unlocks:** `feather-fetch` (RFC 6265 cookies, RFC 9111 cache, CORS) passing natively on Linux.

---

#### Milestone 3 — Headless 2D Graphics & Media Stub *(Unlocks `layout`, `canvas`, `svg`, `runtime` on Linux!)*

5. **`engine/crates/media`** *(headless stub first)*
   - **Today:** HTML5 `<audio>` / `<video>` decoding via Windows Media Foundation (`src/wmf.rs`).
   - **Linux headless backend:** Ship a clean, spec-safe headless no-op/metadata stub under `#[cfg(not(windows))]` first so `feather-runtime` compiles and agents don't stall on media elements; optional GStreamer/FFmpeg playback can follow later.
6. **`engine/crates/gfx`** *(core milestone for layout & screenshots)*
   - **Today:** Text measurement, font loading, image decoding/PNG encoding, and 2D off-screen drawing over DirectWrite / Direct2D / WIC.
   - **Linux headless backend:** Implement `FontLibrary`, `Font::measure`, `Image::decode`, and `Surface` (RGBA off-screen framebuffer + PNG encode) on Linux — e.g., FreeType + HarfBuzz + Fontconfig (for font loading/shaping) with Cairo or a compact software 2D rasterizer, plus libpng/libjpeg/libwebp or minimal decoders. No X11/Wayland windowing required for headless mode!
   - **Unlocks:** `feather-canvas`, `feather-layout`, `feather-svg`, and `feather-runtime` — plus running WPT CSS2 reftests on Linux!

---

#### Milestone 4 — Linux Sandbox, Headless Worker & MCP Integration *(Ships `--engine feather --headless` + `mcp/` on Linux & Docker!)*

7. **`engine/crates/sandbox`**
   - **Today:** Windows AppContainer + Low-IL restricted token + private desktop + Win32k lockdown + ACG + Job Object + framed IPC + shared-memory framebuffer (`SharedFrameSlot`).
   - **Linux backend (Rule of 2 parity):**
     - Process isolation: `unshare` / `clone` with user + network + mount + PID namespaces (when unprivileged userns is available), **Landlock LSM** filesystem restriction (zero host file access), **`seccomp-bpf`** syscall allowlist (blocking raw socket creation and `execve`), **`PR_SET_NO_NEW_PRIVS`**, **`PR_SET_PDEATHSIG(SIGKILL)`** (zero orphan workers), `RLIMIT_AS` / cgroup memory cap, and strict FD close-on-exec (only inherited IPC Unix socketpair + `memfd_create` shared framebuffer FD!).
     - Explicit `--no-sandbox` flag for restricted container environments where user namespaces are disabled by host policy (matching Chromium/Docker conventions).
8. **`engine/crates/viewer` & `src/unix_host.rs` + `mcp/`**
   - **Today:** `viewer` links Win32 windowing (`native/window.cpp`) and `kernel32` memory counters (`src/memory.rs`), and `src/main.rs` routes `--engine feather` only on Windows.
   - **Linux headless backend:**
     - Gate `--window` GUI behind `#[cfg(windows)]` initially; build `feather-viewer` in headless + `--content-worker` + `--remote-debugging-port` mode on Linux.
     - Implement `memory.rs` via `/proc/self/smaps_rollup` / `/proc/self/statm`.
     - Wire `--engine feather` into `src/unix_host.rs` (or a shared cross-platform CDP bridge) and update `mcp/src/engine.ts` executable discovery for Linux (`feather` binary + `feather-viewer` sibling, XDG temp/cache paths instead of `%LOCALAPPDATA%`).
   - **Unlocks:** `feather --engine feather --headless --remote-debugging-port 9222` and `mcp/` (`npm run smoke` — all 39 checks) passing natively on Linux and inside a slim Docker image!

---

## Implementation Notes & Contributing

The core Linux port milestones above are under active maintainer development. If you want to follow along, test builds on your Linux distro, or discuss a specific crate backend:

1. Read the crate's own `engine/crates/<crate>/README.md` to see its exact public API, invariants, and test suite.
2. Open a GitHub issue first before writing a large platform-backend patch so work isn't duplicated.
3. Keep all platform-specific `unsafe` code strictly isolated inside the leaf crate's FFI module with `// SAFETY:` comments, preserving `#![forbid(unsafe_code)]` across the 20 core crates.
4. See [`CONTRIBUTING.md`](../CONTRIBUTING.md) for commit, testing, and security Rule-of-2 guidelines.
