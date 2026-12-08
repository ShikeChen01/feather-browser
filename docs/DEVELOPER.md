# Feather Browser Developer & Release Guide

This guide covers building Feather Browser from source, running automated tests and benchmarks, and packaging publishable Windows releases.

---

## 1. Prerequisites (Windows x64)

- **OS:** Windows 10 (22H2+) or Windows 11 x64
- **Rust:** 1.88+ (`rustup` with `x86_64-pc-windows-msvc`, `clippy`, `rustfmt`)
- **C++ Build Tools:** Visual Studio 2022 Build Tools with C++20 (`cl.exe`) and Windows 10/11 SDK (`rc.exe`, `cabinet.lib`, `comctl32.lib`)
- **Optional (benchmarks & demo video):** Node.js 22+, Python 3.10+ (`pillow`, `numpy`, `opencv-python`, `matplotlib`), `ffmpeg` + `ffprobe`, and Google Chrome

---

## 2. Repository Layout

| Path | Description |
| --- | --- |
| `src/` & `native/` | Parent Windows browser shell (`feather.exe`), `SurfaceHost`, `memstat.cpp`, `blocker.cpp`, `feather_cdp_bridge.rs`. |
| `ui/index.html` | Embedded toolbar, tab strip, start page, and `⚙` Settings drawer. |
| `build.rs` | Compiles C++20 native module + embeds multi-res Feather `.ico`, `VERSIONINFO`, and PerMonitorV2 DPI manifest into `feather.exe`. |
| `engine/` | Independent 28-crate Cargo workspace for Feather's pure-Rust web engine (`feather-viewer.exe`). |
| `installer/` | Independent Cargo crate for `FeatherSetup.exe` (LZMS self-extractor, Win32 `TaskDialogIndirect` UI, version/SHA-256 detection, uninstaller). |
| `tools/` | Release packager (`pack-release.ps1`), parity & multi-site benchmarks, side-by-side video recorder, and chart generator. |
| `.github/workflows/release.yml` | GitHub Actions workflow that builds, tests, smoke-tests, and publishes Windows releases on `v*` tags. |

---

## 3. Building from Source

### Full Release Package (One Command)
```powershell
.\tools\pack-release.ps1 -Build
```
This builds `feather-viewer.exe`, `feather.exe`, and `FeatherSetup.exe` cleanly (serialized with `-j 1` to stay friendly on low-memory hosts) and writes all artifacts into `dist\`:
- `dist\FeatherSetup.exe` — Native Windows GUI + CLI installer/uninstaller
- `dist\Feather-win64.zip` — Portable ZIP bundle
- `dist\SHA256SUMS.txt` — SHA-256 checksums for release publication
- `dist\Feather\` — Unpacked portable folder

### Individual Component Builds
```powershell
# 1. Build the sandboxed Rust engine worker
cargo build --release --manifest-path engine\Cargo.toml -p feather-viewer --target-dir engine\target\viewer

# 2. Build the parent Windows shell (links feather_native + icon/VERSIONINFO/manifest)
cargo build --release --manifest-path Cargo.toml

# 3. Build the installer (reads release feather.exe & feather-viewer.exe)
cargo build --release --manifest-path installer\Cargo.toml --target-dir target\installer
```

---

## 4. Running Tests & Lints

```powershell
# Parent shell lint + 33 unit & live sandboxed E2E tests
cargo clippy --all-targets -- -D warnings
cargo test -- --test-threads=2

# Installer lint + 8 unit tests (SemVer, SHA-256 detection, config upgrade, LZMS round-trip)
cargo clippy --manifest-path installer\Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path installer\Cargo.toml -- --nocapture

# Engine crate tests (example: style, runtime, viewer)
cargo test --manifest-path engine\Cargo.toml -p feather-style -p feather-runtime -p feather-viewer -- --test-threads=2
```

### Parity & Memory Benchmarks
```powershell
# Local deterministic 17/17 CDP parity + 1/5/10-tab RAM benchmark vs Chrome
node tools\engine-parity-bench.mjs

# Live 3-way multi-website benchmark across 10 public sites (Rust Engine, WebView2 Mode, Chrome)
python tools\multi-site-bench.py

# Record side-by-side 1080p demo video with live synchronized telemetry HUD
python tools\record-side-by-side-demo.py

# Regenerate matplotlib benchmark charts from docs/results/*.json
python tools\generate-benchmark-charts.py
```

---

## 5. Cutting & Publishing a Release

1. **Bump versions in sync:**
   - Update `version = "X.Y.Z"` in root `Cargo.toml` and `installer/Cargo.toml` (`build.rs` and `installer/build.rs` derive PE `FILEVERSION`, `PRODUCTVERSION`, and manifest versions automatically from `CARGO_PKG_VERSION`).
2. **Verify locally:**
   - Run `.\tools\pack-release.ps1 -Build`
   - Run `cargo test` in root and `installer/`
   - Run `dist\FeatherSetup.exe --check` and verify silent install/reinstall/uninstall round-trip.
3. **Optional — Authenticode Code Signing:**
   - Before distributing publicly outside your organization, sign `target\release\feather.exe`, `engine\target\viewer\release\feather-viewer.exe`, and `dist\FeatherSetup.exe` with `signtool.exe` and a trusted Windows code-signing certificate (e.g., Azure Trusted Signing or EV cert) to prevent Windows SmartScreen warnings.
4. **Publish via GitHub Actions:**
   ```powershell
   git tag v0.1.1
   git push origin v0.1.1
   ```
   [`.github/workflows/release.yml`](../.github/workflows/release.yml) automatically builds on `windows-latest`, runs unit tests + installer smoke tests (including corrupt-binary auto-reinstall and headless launch), and attaches `FeatherSetup.exe`, `Feather-win64.zip`, and `SHA256SUMS.txt` to the GitHub Release.
