# Feather Browser Developer & Release Guide

This guide covers building Feather Browser from source, running automated tests and benchmarks, and packaging publishable Windows releases.

---

## 1. Prerequisites (Windows x64)

- **OS:** Windows 10 (22H2+) or Windows 11 x64
- **Rust:** 1.88+ (`rustup` with `x86_64-pc-windows-msvc`, `clippy`, `rustfmt`)
- **C++ Build Tools:** Visual Studio 2022 Build Tools with C++20 (`cl.exe`) and Windows 10/11 SDK (`rc.exe`, `cabinet.lib`, `comctl32.lib`)
- **Optional (benchmarks & demo video):** Python 3.10+ (`pillow`, `numpy`, `opencv-python`, `matplotlib`), `ffmpeg` + `ffprobe`, Google Chrome, and Node.js 22+

---

## 2. Repository Layout

| Path | Description |
| --- | --- |
| `src/` & `native/` | Windows browser shell (`feather.exe`), WebView2 host (`view.rs`), native Win32 GDI toolbar & Start Page (`toolbar_host.cpp`), flat-arena C++ blocker (`blocker.cpp`), process-tree memory counter & trimmer (`memstat.cpp`), single-instance IPC (`win_shell.cpp`), and loopback benchmark control (`control.rs`). |
| `ui/index.html` | Optional classic HTML toolbar (`--webview-ui`). |
| `build.rs` | Compiles C++20 native library + embeds multi-res Feather `.ico`, `VERSIONINFO`, and PerMonitorV2 DPI manifest into `feather.exe`. |
| `engine/` | Independent 28-crate Cargo workspace for the optional pure-Rust engine (`feather-viewer.exe`, used by `--engine feather` / `--headless`). |
| `installer/` | Standalone Cargo crate for `FeatherSetup.exe` (LZMS self-extractor, Win32 `TaskDialogIndirect` GUI, WebView2 Runtime detection, SemVer + SHA-256 upgrade/repair detection, uninstaller). |
| `tools/` | Release packager (`pack-release.ps1`), 2-way demo video & GIF recorder (`record-2way-demo.py`), chart generator (`generate-2way-charts.py`), and CDP probes. |
| `.github/workflows/release.yml` | GitHub Actions workflow that builds, lints, tests, smoke-tests, and publishes Windows releases on `v*` tags. |

---

## 3. Building & Packaging from Source

### Full Release Package (One Command)
```powershell
.\tools\pack-release.ps1 -Build
```
Builds `feather-viewer.exe`, `feather.exe`, and `FeatherSetup.exe` cleanly (serialized with `-j 1`) and writes all release artifacts into `dist\`:
- `dist\FeatherSetup.exe` — Native Windows installer & uninstaller (5.83 MiB)
- `dist\Feather-win64.zip` — Portable ZIP bundle (6.05 MiB)
- `dist\SHA256SUMS.txt` — SHA-256 checksums for both distributables
- `dist\Feather\` — Unpacked portable folder

### Individual Component Builds
```powershell
# 1. Build optional pure-Rust engine worker (embedded in installer payload)
cargo build --release --manifest-path engine\Cargo.toml -p feather-viewer --target-dir engine\target\viewer

# 2. Build the parent Windows shell (links feather_native + icon/VERSIONINFO/manifest)
cargo build --release --manifest-path Cargo.toml

# 3. Build FeatherSetup.exe (reads release feather.exe & feather-viewer.exe)
cargo build --release --manifest-path installer\Cargo.toml --target-dir target\installer
```

---

## 4. Running Tests & Lints

```powershell
# Parent shell clippy + 39 unit & E2E tests (run single-threaded to avoid Windows AppContainer profile races)
cargo clippy --all-targets -- -D warnings
cargo test -- --test-threads=1

# Installer clippy + 9 unit tests (SemVer, SHA-256 detection, config upgrade, LZMS round-trip)
cargo clippy --manifest-path installer\Cargo.toml --target-dir target\installer --all-targets -- -D warnings
cargo test --manifest-path installer\Cargo.toml --target-dir target\installer -- --nocapture
```

### Live Benchmarks & Demo Video / README GIF
```powershell
# Record isolated 2-way Feather Browser vs Chrome 158 demo video (1080p MP4), hero stills, auto-playing README GIF, and JSON/CSV telemetry
python tools\record-2way-demo.py

# Regenerate all 4 matplotlib charts in docs/benchmarks/
python tools\generate-2way-charts.py
```

---

## 5. Cutting & Publishing a Release

1. **Bump versions in sync:**
   - Update `version = "X.Y.Z"` in root `Cargo.toml` and `installer/Cargo.toml` (`build.rs` and `installer/build.rs` propagate `CARGO_PKG_VERSION` automatically to PE `VERSIONINFO` and manifests).
2. **Verify locally:**
   - Run `.\tools\pack-release.ps1 -Build`
   - Run shell and installer `cargo clippy` + `cargo test`
   - Smoke-test `dist\FeatherSetup.exe` (silent install, SHA-256 verification, simulated corrupt binary auto-repair, and silent uninstall).
3. **Optional — Authenticode Code Signing:**
   - Sign `target\release\feather.exe`, `engine\target\viewer\release\feather-viewer.exe`, and `dist\FeatherSetup.exe` with `signtool.exe` and a trusted Windows code-signing certificate (e.g., Azure Trusted Signing or EV cert) to eliminate Windows SmartScreen warnings for first-time downloaders.
4. **Tag & Publish via GitHub Actions:**
   ```powershell
   git tag -a v1.0.1 -m "Feather Browser v1.0.1"
   git push origin v1.0.1
   ```
   [`.github/workflows/release.yml`](../.github/workflows/release.yml) automatically builds on `windows-latest`, runs clippy + shell & installer tests + `FeatherSetup.exe` smoke checks, and attaches `FeatherSetup.exe`, `Feather-win64.zip`, and `SHA256SUMS.txt` to the GitHub Release.
