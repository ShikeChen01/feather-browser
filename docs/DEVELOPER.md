# Feather Browser — Developer & Release Guide

Quick guide to building, testing, and shipping Feather Browser on Windows 10/11 x64.

---

## 1. Prerequisites

- Windows 10 (22H2+) or Windows 11 x64
- Rust 1.88+ (`x86_64-pc-windows-msvc`, `clippy`, `rustfmt`)
- Visual Studio 2022 C++20 Build Tools + Windows 10/11 SDK
- Optional (demo video & charts): Python 3.10+ (`pillow`, `numpy`, `opencv-python`, `matplotlib`), `ffmpeg` / `ffprobe`, Google Chrome

---

## 2. Build & Package (One Command)

```powershell
.\tools\pack-release.ps1 -Build
```

Produces everything cleanly in `dist\`:
- `dist\FeatherSetup.exe` — Native Windows installer & uninstaller (5.8 MB)
- `dist\Feather-win64.zip` — Portable archive (6.1 MB)
- `dist\SHA256SUMS.txt` — Release checksums
- `dist\Feather\` — Unpacked portable folder

Run directly from a source build:
```powershell
target\release\feather.exe https://example.com
```

---

## 3. Lint & Test

```powershell
# Browser shell (clippy + 39 unit & E2E tests; single-threaded avoids Windows AppContainer profile races)
cargo clippy --all-targets -- -D warnings
cargo test -- --test-threads=1

# Native installer (clippy + 9 unit tests)
cargo clippy --manifest-path installer\Cargo.toml --target-dir target\installer --all-targets -- -D warnings
cargo test --manifest-path installer\Cargo.toml --target-dir target\installer -- --nocapture
```

---

## 4. Benchmarks & 15-Second Demo

```powershell
python tools\record-2way-demo.py     # Isolated Feather vs Chrome 10-site run + 78s MP4 + JSON/CSV
python tools\build-15s-demo.py       # 15-second 1080p MP4 + 920px auto-playing README GIF
python tools\generate-2way-charts.py # Regenerate all 4 PNG charts
```

---

## 5. Cutting a Release

1. Bump `version` in `Cargo.toml` and `installer/Cargo.toml` together.
2. Run `.\tools\pack-release.ps1 -Build` and both test suites above.
3. Optional: Authenticode-sign `feather.exe`, `feather-viewer.exe`, and `FeatherSetup.exe` with `signtool.exe` to prevent Chrome/SmartScreen unsigned warnings.
4. Tag and push — [`.github/workflows/release.yml`](../.github/workflows/release.yml) builds, tests, smoke-tests, and attaches all release files automatically:
   ```powershell
   git tag -a v1.0.2 -m "Feather Browser v1.0.2"
   git push origin v1.0.2
   ```
   Direct 1-click download links in `README.md` (`/releases/latest/download/FeatherSetup.exe`) update automatically to point at the newest release.
