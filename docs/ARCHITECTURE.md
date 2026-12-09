# Feather Browser — Architecture

Feather is a small Rust + C++20 Windows shell (`feather.exe`) built around a **4-part memory architecture** that keeps 100% Chrome web compatibility while cutting memory dramatically.

```mermaid
flowchart LR
    subgraph Shell["feather.exe (Rust + C++20)"]
        UI["Native Win32 Toolbar & Start Page<br/>(2.7 MB cold idle, 0 WebView2)"]
        BLK["4,805-Domain C++ Host Blocker<br/>(flat arena, O(1) lookup)"]
        MEM["Process-Tree RAM Counter & Trimmer<br/>(EX2 counters + EmptyWorkingSet)"]
        POL["Tab Lifecycle Manager<br/>(Low-Mem -> Freeze zz -> Unload off)"]
    end

    subgraph Runtime["Tuned WebView2 (Starts Lazily on First URL)"]
        BRW["Shared Browser / GPU / Network<br/>(V8 --optimize-for-size, no BFCache/Prerender2)"]
        TABS["Active / Frozen / Unloaded Tabs"]
    end

    UI <--> Shell
    POL --> BRW
    BLK -->|"Drop ad/tracker hosts before network"| BRW
    MEM -->|"Sample & trim physical RAM"| Runtime
    BRW --> TABS
```

---

## The 4 Pillars That Save RAM

1. **Native Win32 Chrome + Lazy WebView2 (`native/toolbar_host.cpp`, `src/native_ui.rs`):**
   The entire tab strip, address bar, autocomplete, bookmark star, Start Page, and `⚙` Settings popover are drawn natively in Win32 GDI. Launching Feather spawns **zero WebView2 processes** (**2.7 MB** total) until you open a real webpage.
2. **Memory-Tuned Chromium Runtime (`src/view.rs`):**
   Turns on V8 `--optimize-for-size`, disables `BackForwardCache`, `SpareRendererForSitePerProcess`, `Prerender2`, `MediaRouter`, and background telemetry, and caps renderer sprawl (`--renderer-process-limit=6`) without breaking sites, video, or DRM.
3. **Flat-Arena C++ Blocker (`native/blocker.cpp`, `assets/blocklist.txt`):**
   Packs 4,805 ad and tracking domains into one contiguous byte array with an open-addressed FNV-1a hash table (zero per-entry heap allocations, < 0.5 MB). Blocking third-party ad requests stops ad iframes from spawning extra renderer processes.
4. **Auto-Freeze + Scroll-Preserving Unload (`native/memstat.cpp`, `src/view.rs`):**
   Background tabs enter low-memory mode immediately, freeze after 30 s (`TrySuspend` + `EmptyWorkingSet` via `feather_trim_tree`), and unload cleanly after 10 min or on 1 click of the RAM badge — saving `(scrollX, scrollY)` so clicking the tab brings you right back where you were reading. Audible tabs are never frozen or unloaded.

---

## Installer & Extras

- **Single-Instance Link Handling (`native/win_shell.cpp`, `src/single_instance.rs`):** Clicking external links or launching Feather a second time forwards the URL straight into your open window over `WM_COPYDATA`.
- **Native Windows Installer (`installer/`):** Standalone 5.8 MB Rust + C++20 `FeatherSetup.exe` using Windows LZMS compression, built-in SHA-256 verification, WebView2 Runtime detection, automatic upgrade/repair of older or corrupted installs, and clean per-user Installed Apps registration (no UAC needed).
- **Optional Pure-Rust Engine (`engine/`):** The repo also includes an experimental 28-crate clean-room Rust engine (`feather-viewer.exe`, AppContainer + Kernel ACG, 98.25% `test262`), still accessible via `feather.exe --engine feather` for CLI/CDP/headless testing.
