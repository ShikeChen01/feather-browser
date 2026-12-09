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
| `src/` & `native/` | Parent Windows browser shell (`feather.exe`), `SurfaceHost`, pure-Win32 `toolbar_host.cpp` (Lite UI), `control.rs` (`--control-port`), `memstat.cpp`, `blocker.cpp`, `feather_cdp_bridge.rs`. |
| `ui/index.html` | Embedded WebView2 toolbar, tab strip, start page, and `⚙` Settings drawer (Feather Full). |
| `build.rs` | Compiles C++20 native module + embeds multi-res Feather `.ico`, `VERSIONINFO`, and PerMonitorV2 DPI manifest into `feather.exe`. |
| `engine/` | Independent 28-crate Cargo workspace for Feather's pure-Rust web engine (`feather-viewer.exe`). |
| `installer/` | Independent Cargo crate for `FeatherLiteSetup.exe` and `FeatherFullSetup.exe` (`FEATHER_EDITION=lite\|full`, LZMS self-extractor, Win32 `TaskDialogIndirect` UI, version/SHA-256 detection, uninstaller). |
| `tools/` | Dual-edition packager (`pack-release.ps1`), 3-way comparison recorder (`record-3way-demo.py`), 3-way chart generator (`generate-3way-charts.py`), parity benchmarks, and CDP probes. |
| `.github/workflows/release.yml` | GitHub Actions workflow that builds, tests, smoke-tests, and publishes Windows releases on `v*` tags. |

---

## 3. Building from Source

### Full Release Package (One Command)
```powershell
.\tools\pack-release.ps1 -Build
```
This builds `feather-viewer.exe`, `feather.exe`, `FeatherLiteSetup.exe`, and `FeatherFullSetup.exe` cleanly (serialized with `-j 1` to stay friendly on low-memory hosts) and writes all release artifacts into `dist\`:
- `dist\FeatherLiteSetup.exe` — Native Windows installer/uninstaller for **Feather Browser Lite** (pure Rust, zero WebView2)
- `dist\FeatherLite-win64.zip` — Portable ZIP bundle for Feather Lite
- `dist\FeatherFullSetup.exe` — Native Windows installer/uninstaller for **Feather Browser Full** (WebView2 + blocker + auto-freeze)
- `dist\FeatherFull-win64.zip` — Portable ZIP bundle for Feather Full
- `dist\SHA256SUMS.txt` — SHA-256 checksums for all 4 distributables
- `dist\FeatherLite\` & `dist\FeatherFull\` — Unpacked portable folders

### Individual Component Builds
```powershell
# 1. Build the sandboxed Rust engine worker
cargo build --release --manifest-path engine\Cargo.toml -p feather-viewer --target-dir engine\target\viewer

# 2. Build the parent Windows shell (links feather_native + icon/VERSIONINFO/manifest)
cargo build --release --manifest-path Cargo.toml

# 3. Build either edition installer (reads release feather.exe & feather-viewer.exe)
$env:FEATHER_EDITION = "lite"
cargo build --release --manifest-path installer\Cargo.toml --target-dir target\installer-lite
$env:FEATHER_EDITION = "full"
cargo build --release --manifest-path installer\Cargo.toml --target-dir target\installer-full
```

---

## 4. Running Tests & Lints

```powershell
# Parent shell lint + 39 unit & live sandboxed E2E tests
cargo clippy --all-targets -- -D warnings
cargo test -- --test-threads=2

# Installer lint + 9 unit tests for BOTH editions (SemVer, SHA-256 detection, config upgrade, LZMS round-trip)
foreach ($ed in @("lite", "full")) {
    $env:FEATHER_EDITION = $ed
    cargo clippy --manifest-path installer\Cargo.toml --target-dir "target\installer-$ed" --all-targets -- -D warnings
    cargo test --manifest-path installer\Cargo.toml --target-dir "target\installer-$ed" -- --nocapture
}

# Engine crate tests (example: style, runtime, viewer)
cargo test --manifest-path engine\Cargo.toml -p feather-style -p feather-runtime -p feather-viewer -- --test-threads=2
```

### Parity & 3-Way Comparison Benchmarks
```powershell
# Local deterministic 17/17 CDP parity + 1/5/10-tab RAM benchmark vs Chrome
node tools\engine-parity-bench.mjs

# Record 3-way 10-website isolated passes & composite 1080p comparison video + JSON/CSV telemetry
python tools\record-3way-demo.py

# Regenerate all 3 matplotlib 3-way comparison charts from docs/results/2026-12-08-3way-comparison.json
python tools\generate-3way-charts.py
```

---

## 5. Cutting & Publishing a Release

1. **Bump versions in sync:**
   - Update `version = "X.Y.Z"` in root `Cargo.toml` and `installer/Cargo.toml` (`build.rs` and `installer/build.rs` derive PE `FILEVERSION`, `PRODUCTVERSION`, and manifest versions automatically from `CARGO_PKG_VERSION`).
2. **Verify locally:**
   - Run `.\tools\pack-release.ps1 -Build`
   - Run `cargo test` in root and `installer/`
   - Run `dist\FeatherLiteSetup.exe --check` and `dist\FeatherFullSetup.exe --check` and verify silent install/reinstall/uninstall round-trips for both editions.
3. **Optional — Authenticode Code Signing:**
   - Before distributing publicly outside your organization, sign `target\release\feather.exe`, `engine\target\viewer\release\feather-viewer.exe`, `dist\FeatherLiteSetup.exe`, and `dist\FeatherFullSetup.exe` with `signtool.exe` and a trusted Windows code-signing certificate (e.g., Azure Trusted Signing or EV cert) to prevent Windows SmartScreen warnings.
4. **Publish via GitHub Actions:**
   ```powershell
   git tag -a v1.0.0 -m "Feather Browser v1.0.0"
   git push origin v1.0.0
   ```
   [`.github/workflows/release.yml`](../.github/workflows/release.yml) automatically builds on `windows-latest`, runs unit tests + dual-edition installer smoke tests (including corrupt-binary auto-reinstall and headless launch), and attaches `FeatherLiteSetup.exe`, `FeatherLite-win64.zip`, `FeatherFullSetup.exe`, `FeatherFull-win64.zip`, and `SHA256SUMS.txt` to the GitHub Release.
