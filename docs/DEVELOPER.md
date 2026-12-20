# Feather Browser — Developer & Release Guide

Build, test, and release Feather Browser across **Linux, macOS, and Windows**. Before opening a pull request, read [`CONTRIBUTING.md`](../CONTRIBUTING.md) for our contributor quickstart, atomic commit style, sandbox security invariants, and testing standards.

---

## 1. Building & Testing on Linux and macOS

### Compatibility Host (`src/unix_host.rs`) — Pure Rust, Zero Native SDKs
```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
./target/release/feather --headless --remote-debugging-port 9222
```

### Pure-Rust Engine — Portable Core Crates (`engine/`)
**11 core engine crates compile and pass tests on Linux and macOS today** with zero external native dependencies; the 8 thin OS-leaf crates are being ported to Unix (Linux & macOS — see [`docs/LINUX_PORT.md`](LINUX_PORT.md)):

```bash
cd engine
cargo fmt --check
cargo test \
  -p feather-bigint -p feather-css -p feather-date -p feather-dom \
  -p feather-forms -p feather-html -p feather-regexp -p feather-style \
  -p feather-url -p feather-webcore -p feather-xml
```

### Official MCP Server (`mcp/`, Node.js 22+)
TypeScript compilation and linting run on any OS:

```bash
cd mcp
npm ci
npm run build
# End-to-end smoke checks require a headless `--engine feather` binary (Windows today; Linux & macOS port in progress):
# npm run smoke
```

---

## 2. Building & Testing on Windows x64

Requires **Rust 1.88+ (Edition 2024)** and **Visual Studio 2022 C++20 Build Tools**.

```powershell
# 1. Pure-Rust engine workspace (all 28 crates)
Push-Location engine
cargo fmt --check
cargo clippy -p feather-runtime -p feather-viewer --all-targets -- -D warnings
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

# 5. Official MCP Server end-to-end smoke tests (39 checks across all 31 tools against headless Feather)
Push-Location mcp
npm ci
npm run build
npm run smoke
Pop-Location
```

> **Note:** On Windows, `discover_worker_exe` prefers `engine/target/viewer/release/feather-viewer.exe` over debug builds. Whenever you modify `engine/`, rebuild the release `feather-viewer` binary before running root integration tests or `mcp` smoke tests.

---

## 3. Running Engine Conformance Suites

Conformance suites (`test262`, `html5lib-tests`, `css-parsing-tests`, `wpt-*`) are pinned at fixed commits in `engine/conformance/suites.json` and treated as read-only:

```bash
cd engine
node conformance/fetch.mjs
```

See each crate's `engine/crates/<crate>/README.md` for its exact conformance command (for example `cargo run -p feather-js --release --example test262 -- --engine interp`).

---

## 4. Reproducing Benchmarks & 15-Second Demo (Windows)

```powershell
python tools\record-2way-demo.py     # Isolated Feather vs Chrome 10-site run + 78s MP4 + JSON/CSV
python tools\build-15s-demo.py       # 15-second 1080p MP4 + 920px auto-playing README GIF
python tools\generate-2way-charts.py # Regenerate all 4 charts in docs/benchmarks/
```

---

## 5. Automated CI & Multi-OS Releases

- **Pull Requests ([`.github/workflows/ci.yml`](../.github/workflows/ci.yml)):** Runs fast, low-cost checks on `ubuntu-latest` (Linux Compatibility Host `fmt`/`clippy`/`test`, all 11 zero-OS-dependency engine crates, and `mcp/` TypeScript build). Heavy OS sandbox E2E tests stay in the repo for local verification rather than running on hosted CI runners.
- **Automatic Release Updates on `main` ([`.github/workflows/release.yml`](../.github/workflows/release.yml)):** Every code push to `main` (ignoring doc-only changes) automatically rebuilds **Windows x64** (`FeatherSetup.exe`, `Feather-win64.zip`), **Linux x64** (`feather-linux-x64.tar.gz`), and **macOS arm64 + x64** (`feather-macos-*.tar.gz`), regenerates `SHA256SUMS.txt`, and publishes/updates the GitHub Release matching `Cargo.toml`'s version so every 1-click download link in `README.md` stays up to date automatically.
- **Cutting a new version:** Bump `version` in both `Cargo.toml` and `installer/Cargo.toml` together and merge into `main` (or push a matching `vX.Y.Z` tag).
