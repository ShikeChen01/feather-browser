# Feather Browser — Developer & Release Guide

Build, test, and release Feather Browser across **Windows, Linux, and macOS**.

---

## 1. Building from Source

### Linux & macOS (Pure Rust — Zero Native SDK Needed)
```bash
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
./target/release/feather --headless --remote-debugging-port 9222
```

### Windows x64 (Rust 1.88+ & Visual Studio 2022 C++20 Build Tools)
```powershell
# Build feather-viewer.exe, feather.exe, FeatherSetup.exe, Feather-win64.zip, and SHA256SUMS.txt into dist\
.\tools\pack-release.ps1 -Build

# Lint & test browser shell + native installer
cargo clippy --all-targets -- -D warnings
cargo test -- --test-threads=1
cargo clippy --manifest-path installer\Cargo.toml --target-dir target\installer --all-targets -- -D warnings
cargo test --manifest-path installer\Cargo.toml --target-dir target\installer
```

---

## 2. Reproducing Benchmarks & 15-Second Demo (Windows)

```powershell
python tools\record-2way-demo.py     # Isolated Feather vs Chrome 10-site run + 78s MP4 + JSON/CSV
python tools\build-15s-demo.py       # 15-second 1080p MP4 + 920px auto-playing README GIF
python tools\generate-2way-charts.py # Regenerate all 4 charts in docs/benchmarks/
```

---

## 3. Cutting a Multi-OS Release

1. Bump `version` in `Cargo.toml` and `installer/Cargo.toml` together.
2. Tag and push:
   ```bash
   git tag -a v1.1.0 -m "Feather Browser v1.1.0"
   git push origin v1.1.0
   ```
3. [`.github/workflows/release.yml`](../.github/workflows/release.yml) automatically builds, lints, tests, and smoke-tests on **Windows x64**, **Linux x64**, and **macOS (arm64 + x64)**, generates unified `SHA256SUMS.txt`, and publishes all platform binaries to the GitHub Release so every 1-click download link in `README.md` updates automatically.
