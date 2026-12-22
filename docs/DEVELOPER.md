# Feather Browser `v1.5.0` — Developer & Release Guide

Build, test, and release Feather Browser `v1.5.0` across **Linux, macOS, and Windows**. Feather is primarily a `#![forbid(unsafe_code)]` Rust host for Linux and macOS (`src/unix_host.rs`) wrapping system Chromium/Chrome/Brave/Edge, paired with a `1.1 MiB` Rust + Win32 host for Windows (`src/win_main.rs` + C++20 helpers in `native/` wrapping system WebView2) and a Node.js 22+ stdio MCP server in `mcp/`. Before opening a pull request, read [`CONTRIBUTING.md`](../CONTRIBUTING.md) for contributor setup, commit conventions, security invariants, and testing standards.

---

## 1. Prerequisites

- **Rust 1.88+ (Edition 2024)** with `rustfmt` and `clippy` (`rustup component add rustfmt clippy`).
- **Linux & macOS:** Standard Rust toolchain only (the Unix host in `src/unix_host.rs` is `#![forbid(unsafe_code)]` with `serde_json` and `signal-hook` as its only direct Cargo dependencies; runtime wraps system Chromium/Chrome/Brave/Edge).
- **Windows x64:** Visual Studio 2022 C++20 Build Tools (compiles `native/` C++20 helpers for the native Win32 toolbar in `native/toolbar_host.cpp`, process-tree memory accounting and frozen-tab trimming in `native/memstat.cpp`, and the 4,570-domain flat-arena blocker in `native/blocker.cpp`).
- **Node.js 22+:** For the stdio MCP server in `mcp/`.

---

## 2. Building & Testing on Linux

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test -- --nocapture
cargo build --release

# Launch headless Feather v1.5.0 over CDP (add --no-sandbox inside unprivileged Docker containers)
./target/release/feather --headless --remote-debugging-port 9222 --memory-budget-mb 800
```

---

## 3. Building & Testing on macOS

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test -- --nocapture
cargo build --release

# Launch headless Feather v1.5.0 over CDP
./target/release/feather --headless --remote-debugging-port 9222 --memory-budget-mb 800
```

---

## 4. Building & Testing on Windows x64

```powershell
# 1. Browser host + native C++20 helpers
#    Use --test-threads=1 on Windows because process-tree memory tests inspect
#    child processes of the test runner.
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test -- --test-threads=1
cargo build --release

# 2. Native Windows installer (FeatherSetup.exe + uninstaller)
cargo clippy --manifest-path installer\Cargo.toml --target-dir target\installer --all-targets -- -D warnings
cargo test --manifest-path installer\Cargo.toml --target-dir target\installer

# 3. Full release package (1.1 MiB feather.exe, FeatherSetup.exe, Feather-win64.zip, SHA256SUMS.txt)
.\tools\pack-release.ps1 -Build
```

---

## 5. MCP Server (`mcp/` — `v1.5.0`, Node.js 22+)

Builds and runs all three end-to-end verification suites (**75/75 checks**) against headless Feather Browser `v1.5.0` on **Linux, macOS, and Windows** (see [`docs/MCP.md`](MCP.md) and [`mcp/README.md`](../mcp/README.md)):

```bash
cd mcp
npm ci
npm run build
npm run smoke           # 49/49 checks across all 46 native feather_* tools
npm run smoke:compat    # 17/17 checks across all 57 @playwright/mcp browser_* tools & --compat both (103 tools)
npm run smoke:devtools  #  9/9  checks across all 32 chrome-devtools-mcp tools & --compat all (135 tools)
```

---

## 6. Reproducing Benchmarks & Demo Videos (Windows)

Benchmark harnesses and chart generators live in [`tools/`](../tools/):

```powershell
python tools\record-2way-demo.py       # Isolated Feather vs Chrome 10-site benchmark run + JSON/CSV
python tools\generate-v15-charts.py    # Regenerate v1.5.0 benchmark charts in docs/benchmarks/
python tools\build-60s-demo.py         # Build 60-second v1.5.0 demo video
```

---

## 7. Automated CI & Multi-OS Releases

- **Pull Requests & Branch Pushes ([`.github/workflows/ci.yml`](../.github/workflows/ci.yml)):** Runs four jobs:
  1. **`linux-ci` (`ubuntu-latest`):** `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test -- --nocapture`, and `cargo build --release`.
  2. **`macos-ci` (`macos-latest`):** `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test -- --nocapture`, and `cargo build --release`.
  3. **`windows-ci` (`windows-latest`):** Root `fmt`/`clippy`/`test -- --test-threads=1`/`build --release` plus `installer/` `clippy` and `test`.
  4. **`mcp-smoke` (`ubuntu-latest`, Node.js 22):** builds Feather and the MCP server, then runs all three smoke suites (`75` checks) against system Chrome.
- **Automatic releases from `main` ([`.github/workflows/release.yml`](../.github/workflows/release.yml)):** Merging into `main` publishes `v<version in Cargo.toml>` if that version has no release yet, and creates the tag. After that, every push to `main` that changes code rebuilds the files of that same release; doc-only pushes are skipped ([`tools/release-check.sh`](../tools/release-check.sh) decides). Each run builds and tests **Linux x64** (`feather-linux-x64.tar.gz`), **macOS arm64 + x64** (`feather-macos-*.tar.gz`) and **Windows x64** (`FeatherSetup.exe`, `Feather-win64.zip` + automated install/SHA-256/repair/headless/uninstall smoke test) and writes `SHA256SUMS.txt`. Nothing is published unless all three pass.
- **Trying a release without publishing:** `gh workflow run release.yml --ref <branch>` builds, tests and packages everything. Only `main` and `v*` tags publish.
- **Cutting a new version:** Bump `version` in `Cargo.toml`, `installer/Cargo.toml`, and `mcp/package.json` (`mcp/src/config.ts`) together and merge into `main` (or push a matching `vX.Y.Z` tag).
