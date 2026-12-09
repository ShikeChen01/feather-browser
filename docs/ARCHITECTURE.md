# Feather Browser Architecture

Feather Browser is a lightweight Windows native browser shell (`feather.exe`) written in Rust and C++20 around a **4-pillar memory-optimized WebView2 host layer** that achieves **100% Chromium web compatibility** at a fraction of Chrome's RAM footprint — while also retaining an optional experimental clean-room pure-Rust engine (`--engine feather`, `engine/`).

---

## 1. High-Level Process Architecture

```mermaid
flowchart LR
    subgraph Parent["Parent Shell: feather.exe (Rust + C++20 Win32)"]
        UI["Native Win32 GDI Toolbar & Start Page<br/>(toolbar_host.cpp — 2.7 MiB Cold Idle, 0 WebView2)"]
        BLK["Flat-Arena Host Blocker<br/>(blocker.cpp — 4,805 Domains, O(1) Allocation-Free)"]
        MEM["Process-Tree Memory Manager & Trimmer<br/>(memstat.cpp — EX2 Counters + EmptyWorkingSet)"]
        IPC["Single-Instance WM_COPYDATA IPC<br/>(win_shell.cpp + single_instance.rs)"]
        POL["Tab Lifecycle Controller<br/>(Low-Mem -> Auto-Freeze zz -> Scroll-Preserving Unload off)"]
    end

    subgraph Runtime["Tuned WebView2 Runtime (Lazy-Initialized on First URL)"]
        BRW["Browser / GPU / Network<br/>(V8 --optimize-for-size, No BFCache/Prerender2/SpareRenderer)"]
        T1["Active Tab Renderer"]
        T2["Frozen Tab (zz, Trimmed)"]
        T3["Unloaded Tab (off, 0 MB + Saved Scroll)"]
    end

    UI <--> Parent
    POL --> BRW
    BLK -->|"Drop Blocked Hosts Pre-Network"| BRW
    MEM -->|"Sample & Trim Working Set"| Runtime
    BRW --> T1
    BRW --> T2
```

---

## 2. The 4-Pillar WebView2 Memory Architecture

1. **Zero-WebView2 Native Win32 Chrome & Lazy Initialization (`native/toolbar_host.cpp`, `src/native_ui.rs`):**
   - The entire browser UI — tab strip (`×` close, `+` new tab, `zz`/`off` badges, middle-click close), navigation buttons, subclassed Win32 `EDIT` address bar with inline history/bookmark autocomplete, bookmark star (`☆`/`★`), `Shield` pill with per-tab blocked counter, live clickable RAM pill, native Start Page, and interactive `⚙` Settings popover — is rendered directly via double-buffered Win32 GDI inside `feather.exe`.
   - Launching Feather to the Start Page starts **zero `msedgewebview2.exe` processes** (**2.7 MiB** Private Working Set). WebView2 initializes lazily only when you navigate to a real website.

2. **Memory-Tuned Chromium & V8 Runtime Flags (`src/view.rs`):**
   - Configures the shared WebView2 environment with `--js-flags=--optimize-for-size`, disables `BackForwardCache`, `SpareRendererForSitePerProcess`, `Prerender2`, `MediaRouter`, and `OptimizationHints`, disables background networking / telemetry, and bounds renderer process sprawl (`--renderer-process-limit=6`) without breaking modern sites, video playback, or DRM.

3. **Flat-Arena 4,805-Domain C++ Host Blocker (`native/blocker.cpp`, `assets/blocklist.txt`):**
   - Compiles 4,805 curated ad and tracking domains (Peter Lowe + Disconnect + Feather baseline) into a single contiguous byte arena indexed by an open-addressed 64-bit FNV-1a hash table with **zero per-entry heap allocations**.
   - Intercepts requests at the WebView2 `WebResourceRequested` hook before third-party ad scripts or iframes can connect or spawn extra site-isolated renderer processes.

4. **Scroll-Preserving Tab Hibernation & OS Working-Set Trimming (`native/memstat.cpp`, `src/view.rs`):**
   - **Immediate Low-Memory Mode:** Background tabs enter WebView2 low-memory mode as soon as you switch away.
   - **Auto-Freeze (`zz`):** After `suspend_after_secs` (default `30 s`), background tabs freeze timers/scripts via `TrySuspend` and invoke `feather_trim_tree` (`EmptyWorkingSet`) to return cold physical pages immediately to Windows.
   - **Scroll-Preserving Unload (`off`):** After `discard_after_secs` (default `600 s`), when `memory_budget_mb` (default `1,200 MB`) is exceeded, or on **1-click of the toolbar RAM pill**, Feather captures `(window.scrollX, window.scrollY)` and destroys the background WebView2 instance completely (reclaiming both Private Working Set and Private Commit), then automatically restores your exact scroll offset on click.

---

## 3. Tab Memory Lifecycle

```mermaid
stateDiagram-v2
    [*] --> StartPage: New empty tab (0 WebView2)
    StartPage --> Active: Navigate to URL
    Active --> LowMemory: Tab goes to background (captures scrollX/scrollY)
    LowMemory --> Frozen: Idle > suspend_after_secs (30s)<br/>TrySuspend + EmptyWorkingSet (Badge: zz)
    Frozen --> Unloaded: Idle > discard_after_secs (600s)<br/>or RAM > budget or 1-click RAM pill<br/>Destroy WebView2 (Badge: off)
    LowMemory --> Active: User selects tab
    Frozen --> Active: User selects tab (instant resume)
    Unloaded --> Active: User selects tab (reloads URL & restores scroll)
```

Audible tabs (e.g., playing music or video) are automatically exempted from freezing and unloading.

---

## 4. Process-Tree Accounting & Single-Instance IPC

- **Accurate Task-Manager Memory Accounting (`native/memstat.cpp`):** Walks Feather's full process tree via `CreateToolhelp32Snapshot` with `GetProcessTimes` PID-reuse verification and sums exact `PrivateWorkingSetSize` and `PrivateUsage` via `PROCESS_MEMORY_COUNTERS_EX2`.
- **Per-Profile Single-Instance Forwarding (`native/win_shell.cpp`, `src/single_instance.rs`):** External link clicks and second launches forward URLs into the already-running Feather window over a hidden message-only `WM_COPYDATA` HWND keyed by profile path hash (bypassed automatically for `--headless`, `--remote-debugging-port`, and `--control-port` sessions).

---

## 5. Native Windows LZMS Installer (`installer/`)

`FeatherSetup.exe` (~5.83 MiB) is a standalone Rust + C++20 Win32 installer/uninstaller with zero external dependencies:
- **Payload:** Embeds LZMS-compressed `feather.exe` and `feather-viewer.exe` via Windows `cabinet.lib`, verified with built-in FIPS 180-4 SHA-256 before writing.
- **WebView2 Runtime Detection (`feather_detect_webview2_runtime`):** Checks Windows registry `HKLM`/`HKCU` WebView2 client keys before installing and provides a clear guidance message if missing on older Windows 10 systems.
- **Smart Version & Integrity Detection:** Compares `HKCU` Installed Apps metadata (`DisplayVersion`, `InstallLocation`, `PayloadSha256`) and hashes on-disk binaries to distinguish `Fresh`, `OlderVersion`, `WrongOrCorrupted`, and `UpToDate`.
- **Safe Auto-Close Reinstall:** Closes only `feather.exe`/`feather-viewer.exe` processes residing inside `%LOCALAPPDATA%\Programs\Feather`, cleans stale binaries, writes atomically with retry handling, preserves user profile data, creates Start Menu/Desktop `.lnk` shortcuts, and registers cleanly in **Installed Apps** (`HKCU`, zero UAC).

---

## 6. Optional Experimental Pure-Rust Engine (`--engine feather`)

The repository also contains a clean-room 28-crate Rust browser engine (`engine/`, compiled into `feather-viewer.exe`) featuring a bytecode JS VM (**98.25% `test262`**), CSS Grid/Flexbox/Shadow DOM layout, DirectWrite/WIC graphics, and Windows **AppContainer + Low-IL + Kernel ACG + Job Object** content-worker isolation with zero-copy shared-memory frames and headless `feather-cdp` automation. It remains selectable via `feather.exe --engine feather` for CLI/CDP/headless testing.
