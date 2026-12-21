# Feather Browser — Developer & Release Guide

Build, test, and release Feather Browser across **Linux, macOS, and Windows**. Before opening a pull request, read [`CONTRIBUTING.md`](../CONTRIBUTING.md) for our contributor quickstart, atomic commit style, sandbox security invariants, and testing standards.

---

## 1. Building & Testing on Linux and macOS

### Prerequisites
- **Rust 1.88+ (Edition 2024)** with `rustfmt` and `clippy`.
- **Linux**: C++20 toolchain (`g++` or `clang++`) and standard runtime libraries for `dlopen` backends (`libicu-dev`, `libcurl4`, `libcairo2`, `libfreetype6`, `libfontconfig1`, `libharfbuzz0b`, `libjpeg-turbo8`, `libwebp7`, `fonts-dejavu-core`).
- **macOS**: Xcode Command Line Tools (all OS frameworks and libraries are pre-installed).
- **Node.js 22+** for `mcp/`.

### Root Shell (`src/unix_host.rs`) — Compatibility Host + Native `--engine feather`
```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release

# Run pure-Rust headless engine over CDP
./target/release/feather --engine feather --headless --remote-debugging-port 9222

# Or run Compatibility Host mode
./target/release/feather --headless --remote-debugging-port 9222
```

### Pure-Rust Engine Workspace (`engine/`) — All 28 Crates
All 11 zero-OS-dependency core crates, all 9 safe-Rust layered crates, and all 8 native OS-leaf crates build and pass tests natively on Linux and macOS:

```bash
cd engine
cargo clippy --no-deps --all-targets \
  -p feather-wincrypto -p feather-encoding -p feather-icu -p feather-net \
  -p feather-fetch -p feather-cdp -p feather-security -p feather-media \
  -p feather-gfx -p feather-canvas -p feather-svg -p feather-sandbox \
  -p feather-runtime -p feather-viewer -- -D warnings

# 11 pure-Rust core crates (self-contained unit & integration tests)
cargo test \
  -p feather-bigint -p feather-date -p feather-dom -p feather-forms \
  -p feather-regexp -p feather-style -p feather-webcore -p feather-xml
cargo test -p feather-css --lib --test robustness --test selectors
cargo test -p feather-html --lib --test parsing
cargo test -p feather-url --lib

# Native OS-leaf, sandbox, runtime, and viewer crates
cargo build -p feather-sandbox --example sandbox_probe
cargo test \
  -p feather-wincrypto -p feather-icu -p feather-net -p feather-fetch \
  -p feather-cdp -p feather-security -p feather-media -p feather-svg \
  -p feather-sandbox -p feather-runtime -p feather-viewer
cargo test -p feather-encoding --lib
cargo test -p feather-canvas --lib --test canvas_suite
cargo test -p feather-gfx --lib --test deferred --test l5b --test layers --test pixels --test scaled

# Release headless engine binary
cargo build --release -p feather-viewer
```

### Official 37-Tool MCP Server (`mcp/`, Node.js 22+)
Builds and runs all **44 end-to-end smoke checks** across all 37 tools on **Linux, macOS, and Windows** (see [`docs/MCP.md`](MCP.md) and [`mcp/README.md`](../mcp/README.md)):

```bash
cd mcp
npm ci
npm run build
npm run smoke
```

---

## 2. Building & Testing on Windows x64

Requires **Rust 1.88+ (Edition 2024)** and **Visual Studio 2022 C++20 Build Tools**.

```powershell
# 1. Pure-Rust engine workspace (all 28 crates)
Push-Location engine
cargo clippy --no-deps -p feather-runtime -p feather-viewer --all-targets -- -D warnings
cargo test -p feather-runtime
cargo test -p feather-viewer
cargo build --release -p feather-viewer --target-dir target\viewer
Pop-Location

# 2. Browser shell (use --test-threads=1 on Windows because process-tree
#    memory tests inspect child processes of the test runner)
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test -- --test-threads=1
cargo build --release

# 3. Full release package (feather-viewer.exe, feather.exe, FeatherSetup.exe, Feather-win64.zip, SHA256SUMS.txt)
.\tools\pack-release.ps1 -Build

# 4. Native Windows installer (when touching installer/)
cargo clippy --manifest-path installer\Cargo.toml --target-dir target\installer --all-targets -- -D warnings
cargo test --manifest-path installer\Cargo.toml --target-dir target\installer

# 5. Official 37-tool MCP Server (+ Playwright compat) end-to-end smoke tests against headless Feather
Push-Location mcp
npm ci
npm run build
npm run smoke        # 44 native feather_* checks
npm run smoke:compat # 13 @playwright/mcp drop-in compat checks
Pop-Location
```

> **Note:** On Windows, `discover_worker_exe` prefers `engine/target/viewer/release/feather-viewer.exe` over debug builds. Whenever you modify `engine/`, rebuild the release `feather-viewer` binary before running root integration tests or `mcp` smoke tests.

---

## 3. Running Engine Conformance Suites

Conformance suites (`test262`, `html5lib-tests`, `css-parsing-tests`, `wpt-*`, `Ahem.ttf`) are pinned at fixed commits in `engine/conformance/suites.json` and treated as read-only:

```bash
cd engine
node conformance/fetch.mjs
```

See each crate's `engine/crates/<crate>/README.md` for its exact conformance command (for example `cargo run -p feather-js --release --example test262 -- --engine interp`).

---

## 4. Reproducing `v1.5` Benchmarks, Charts & 60-Second Showcase Videos

```powershell
# Cross-platform v1.5 benchmark suite (Windows, Linux, macOS — zero npm dependencies)
node tools\benchmark-suite.mjs --tabs 1,5,10,25 --runs 3 --out docs\results\2026-12-21-v15-benchmark.json
python tools\generate-v15-charts.py --input docs\results\2026-12-21-v15-benchmark.json --out-dir docs\benchmarks

# 60-second 1080p showcase videos + inline preview GIFs
python tools\build-60s-demo.py              # 60s desktop 10-site demo + preview GIF
python tools\record-benchmark-videos.py     # 60s Agent Workflow, Fleet Scaling & Graphics Tradeoff videos + GIFs

# Compatibility Host 10-site memory capture + charts (Windows)
python tools\record-2way-demo.py
python tools\generate-2way-charts.py
```

---

## 5. Automated CI & Multi-OS Releases

- **Pull Requests ([`.github/workflows/ci.yml`](../.github/workflows/ci.yml)):** Runs three jobs on every PR:
  1. **`linux-engine-and-shell` (`ubuntu-latest`):** Installs native runtime libraries (`libicu`, `libcurl4`, `libcairo2`, `libfreetype6`, `libfontconfig1`, `libharfbuzz0b`, `libjpeg-turbo8`, `libwebp7`, `fonts-dejavu-core`), runs root shell `fmt`/`clippy`/`test`, strict engine `clippy -D warnings`, tests across all 11 pure crates and 14 native/core engine crates (including `feather-sandbox`, `feather-runtime`, `feather-viewer`, `feather-gfx`, `feather-canvas`, `feather-svg`), and builds release `feather-viewer` and `feather`.
  2. **`macos-engine-and-shell` (`macos-latest`):** Runs root shell `fmt`/`clippy`/`test`, `cargo check -p feather-viewer`, and native macOS engine crate tests (`wincrypto`, `encoding`, `icu`, `net`, `media`, `gfx`, `sandbox`, `viewer`).
  3. **`mcp-build` (`ubuntu-latest`):** Runs `npm ci && npm run build` on the official 37-tool MCP server in `mcp/`.
- **Automatic Release Updates on `main` ([`.github/workflows/release.yml`](../.github/workflows/release.yml)):** Every code push to `main` (ignoring doc-only changes) automatically rebuilds **Windows x64** (`FeatherSetup.exe`, `Feather-win64.zip`), **Linux x64** (`feather-linux-x64.tar.gz`), and **macOS arm64 + x64** (`feather-macos-*.tar.gz`), regenerates `SHA256SUMS.txt`, and publishes/updates the GitHub Release matching `Cargo.toml`'s version.
- **Cutting a new version:** Bump `version` in both `Cargo.toml` and `installer/Cargo.toml` together and merge into `main` (or push a matching `vX.Y.Z` tag).
