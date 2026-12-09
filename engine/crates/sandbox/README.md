# feather-sandbox

Chromium-style Windows content-process sandboxing and framed IPC for the Feather engine.

A content process (`SandboxPolicy::content_process`) runs in a per-process **AppContainer with no capabilities**, on top of a **Low-integrity restricted token**, on a **desktop of its own**, with **Win32k lockdown**, **Arbitrary Code Guard**, **no child processes**, image-load / font / CFG / CET / ASLR / heap mitigations, inside a **kill-on-close Job Object** with a memory cap, and it inherits strictly **two pipe handles** for framed IPC plus any explicitly brokered **`SharedMemory` handles** (`SpawnOptions`). Only Win32 APIs, no runtime crates; `cc` builds the C++ layer.

```mermaid
flowchart LR
    classDef win fill:#fde8e8,stroke:#c53030,color:#1a202c

    browser["Browser / broker<br/>SandboxedProcess + IpcChannel + SharedFrameSlot"] --> rust["Safe Rust API<br/>lib.rs, policy.rs, ipc.rs, shm.rs"]
    rust --> ffi["src/ffi.rs<br/>(the only unsafe code)"]
    ffi --> cpp["native/sandbox.cpp<br/>RAII Win32 launcher, pipes, sections"]
    cpp --> os["Windows kernel<br/>lowbox token · Low IL · private desktop<br/>Win32k off · ACG · Job Object · Handle List"]
    os --> child["Content process<br/>IpcChannel + SharedFrameSlot::from_child_env()"]

    class cpp,os win
```

## Layers: what each blocks, what it does not, and the test that proves it

All tests are in `tests/sandbox.rs` and spawn `examples/sandbox_probe.exe`, which runs commands sent over the IPC pipe and reports Win32 error codes. Each "blocked" result has a control run (the same policy minus that layer, or `SandboxPolicy::minimal()`) showing the operation succeeds without it.

| Layer | Blocks | Does not block | Proved by |
| --- | --- | --- | --- |
| **AppContainer**, zero capabilities, fresh package SID per launch | Reading the user's files: a file the parent creates in `%USERPROFILE%` gives `ERROR_ACCESS_DENIED` (5); the Low-IL-only control reads it. TCP to `127.0.0.1`: the SYN is dropped, so `connect` times out; the Low-IL-only control connects. Opening the parent process for any right, even `PROCESS_QUERY_LIMITED_INFORMATION`: 5. Opening `WinSta0`: 5. Not tested here, but follows from the design: the per-process token has no named-object directory, so the child cannot create named kernel objects; and one content process cannot reach another's objects, because their SIDs differ. | Objects whose DACL grants `ALL APPLICATION PACKAGES` (System32, much of `HKLM`, some devices). Reading is still possible wherever an ACE names that group. Objects the broker grants on purpose (`grant_read`), which is the intended way to hand over a file. | `app_container_blocks_reading_a_file_in_the_user_profile`, `app_container_blocks_tcp_connections_to_loopback`, `sandboxed_child_cannot_open_the_parent_process` |
| **Less-privileged AppContainer** (opt-in, `AppContainer::Named` only) | Objects granted only to `ALL APPLICATION PACKAGES`: a file granted to that group is read by a normal AppContainer child and refused (5) to the LPAC child. | Objects granted to `ALL RESTRICTED APPLICATION PACKAGES` (System32 DLLs; needed to start). | `named_app_container_profile_and_lpac_then_profile_is_deleted` |
| **Low-integrity restricted token** (`DISABLE_MAX_PRIVILEGE`, `S-1-16-4096`) | Writes to anything at Medium or higher (a directory in `%TEMP%`: 5), and all privileges except `SeChangeNotifyPrivilege`. It also blocks UIPI messages to higher-integrity windows (Windows behaviour, not tested here). | Reads (integrity only stops "write up"; that is why the AppContainer is needed). Groups stay enabled (see below). | `low_integrity_restricted_token_enforces_low_rid_and_blocks_medium_writes`, `content_process_reports_every_exploit_mitigation` (privilege count at most 1) |
| **Private desktop** on a non-interactive window station | Seeing or messaging the user's windows. A drawing child (no Win32k lockdown) is connected to its own `FeatherContent_*` desktop, `FindWindowW("Shell_TrayWnd")` finds nothing, and `OpenWindowStationW("WinSta0")` is denied. The control child on `WinSta0\Default` finds the taskbar. It also keeps WinSta0's clipboard, global atoms and hooks out of reach. | Windows returns the logon session's one non-interactive station (`Service-0x0-<luid>$`) for every launch, so children of one broker share that station's clipboard and atom table (never a desktop). | `win32k_lockdown_and_private_desktop_keep_the_child_off_the_users_desktop` |
| **Win32k lockdown** (`WIN32K_SYSTEM_CALL_DISABLE_ALWAYS_ON`, on by default) | Every USER/GDI system call, and with it the kernel's largest attack surface. user32 does not even initialise in the child (`LoadLibrary` fails with error 8), so it cannot create windows, read the clipboard or open a window station. | Nothing a non-drawing process needs. A process that must draw turns it off (`with_win32k_lockdown(false)`) and relies on the private desktop instead; drawing belongs in the broker. | same test, part 1, plus the probe flag `win32k_disabled=1` |
| **Arbitrary Code Guard** (`PROHIBIT_DYNAMIC_CODE_ALWAYS_ON`) | Executable memory: `VirtualAlloc(PAGE_EXECUTE_READWRITE)` and `VirtualProtect(RW -> RX)` return `ERROR_DYNAMIC_CODE_BLOCKED` (1655). Feather has no JIT, so nothing needs it. | Code-reuse attacks within existing images (CFG/CET cover part of that). | `kernel_acg_blocks_rwx_alloc_and_rx_protect` |
| **No child processes** (`CHILD_PROCESS_RESTRICTED` + job `ActiveProcessLimit = 1`) | `CreateProcessW("cmd.exe")`: `ERROR_CHILD_PROCESS_BLOCKED` (367). | Asking the broker to start one (the broker decides). | `child_process_spawning_is_blocked_by_kernel` |
| **Image-load and other cheap mitigations** | DLLs from UNC/WebDAV paths, Low-labelled DLLs, DLL planting next to the exe (System32 first), non-system fonts, AppInit DLLs / global hooks / Winsock LSPs, use of invalid handles, heap corruption (terminates), low-entropy or non-relocated images. CFG and CET shadow stacks are on: this machine's i5-12600KF reports `cet_shadow_stacks=1`. | Non-Microsoft DLLs (`block_non_microsoft_binaries` is off for unsigned dev builds). CFG checks only code built with `/guard:cf`; Rust builds without it unless `-C control-flow-guard` is set. CET runs in compatibility mode and is a no-op on CPUs without it. | `content_process_reports_every_exploit_mitigation` |
| **Job Object** | Outliving the broker (`KILL_ON_JOB_CLOSE`: a sleeping child dies in a few ms on drop), private commit over the cap (64 MiB allocation under a 32 MiB cap: `OOM`, incremental allocation stops at 28 MiB), crash dialogs, and job UI limits (clipboard, desktop switching, display settings, USER handles of other processes, global atoms; not tested separately). | CPU time and I/O bandwidth (no rate limits set). | `job_object_ipc_roundtrip_and_kill_on_close_leave_zero_orphans`, `job_memory_limit_blocks_over_budget_allocation_cleanly`, `explicit_kill_terminates_sleeping_child_and_closes_ipc` |
| **Handle list + framed IPC + brokered `SharedMemory`** | Inheriting anything outside the allow-list (`PROC_THREAD_ATTRIBUTE_HANDLE_LIST`: strictly the 2 IPC pipes + explicitly attached `SharedMemory` handles duplicated with `FILE_MAP_READ` or `FILE_MAP_READ \| FILE_MAP_WRITE`), frames over 16 MiB, sections over 64 MiB, read-write escalation on read-only handles (`ERROR_ACCESS_DENIED`), and oversized `from_inherited` mappings (rejected via `VirtualQuery`). | Malicious *content* of IPC frames or shared-memory headers: the broker validates every message and `SharedFrameSlot::read_frame()` copies and bounds-checks every `FrameHeader` field (`width, height <= 8192`, `stride * height == byte_len <= payload_cap`). | `job_object_ipc_roundtrip_and_kill_on_close_leave_zero_orphans`, `app_container_zero_copy_1080p_rgba_framebuffer` (1920×1080×4 = 7.91 MiB RGBA with 16-byte IPC notice inside full AppContainer), `sandboxed_child_cannot_escalate_readonly_shm_or_open_unlisted_handles`, `sandboxed_child_inherits_multiple_named_shm_handles_and_custom_env`, `ipc::tests`, `shm::tests` |

## Why AppContainer on top of a restricted token, not Chromium's lockdown token

Chromium's renderer token is "lockdown": every group deny-only, a restricting-SID list of just the NULL SID, Untrusted integrity. A token like that cannot load a DLL, so Chromium starts the process impersonating a looser token and the child drops it with `LowerToken()` once it has initialised. That needs cooperation from the child and a second token per launch.

An AppContainer gives the same default-deny second access check without that dance. Every access must be granted both to the user/groups and to the package SID (or a capability, or `ALL APPLICATION PACKAGES`), and the kernel and loader already handle AppContainer processes. It also brings something the lockdown token does not: Windows Filtering Platform refuses network access to an AppContainer without the `internetClient`/`privateNetworkClientServer` capabilities, and loopback to one without a loopback exemption.

The two do combine. The kernel builds the lowbox token from our restricted token, so the child keeps `DISABLE_MAX_PRIVILEGE` (one privilege left) and the Low label. Deny-only groups are not used, because with an AppContainer they would only narrow objects that already grant `ALL APPLICATION PACKAGES` (mostly System32), and without the impersonation dance they would likely break DLL loading from System32, which grants `BUILTIN\Users`.

Two ways to get the AppContainer, both with zero capabilities:

- **`AppContainer::PerProcess`** (the default): a fresh name per launch, its SID from `DeriveAppContainerSidFromAppContainerName`, and the primary lowbox token built in `sandbox.cpp` with `NtCreateLowBoxToken` from the restricted token. This is what Chromium's lowbox mode does. Nothing is registered and nothing outlives the child.
- **`AppContainer::Named(name)`**: `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES` with the SID of `name`. Windows only accepts this for a **registered profile**: without one, `CreateProcess` fails with `ERROR_FILE_NOT_FOUND` (2). This was found live, and the profile test asserts it. Register the profile with `AppContainerProfile::create` (`CreateAppContainerProfile`; deleted on drop with `DeleteAppContainerProfile`). This is also the only mode that can opt out of `ALL APPLICATION PACKAGES` (LPAC). The tests use the fixed test-only name `Feather.SandboxTest`, delete it before and after, and check that it is really gone.

`user32.dll` and `userenv.dll` are loaded at run time, never imported, so a Win32k-locked child never has user32 in its import table.

## Usage

```rust
use feather_sandbox::{
    FrameReadyNotice, SandboxPolicy, SandboxedProcess, SharedFrameSlot, ShmAccess, SpawnOptions,
    grant_read,
};

// Broker:
let slot = SharedFrameSlot::create(1920, 1080)?;
let policy = SandboxPolicy::content_process(256 * 1024 * 1024);
let options = SpawnOptions::new().with_frame_slot(&slot, ShmAccess::ReadWrite);
let mut child = SandboxedProcess::spawn_with_options("content_worker.exe", &[], &policy, &options)?;
// Hand one file to this child only:
grant_read(r"C:\path\to\cached\page.html", child.app_container_sid().unwrap())?;
// Receive 16-byte frame-ready notice over IPC, then read RGBA pixels zero-copy:
let notice = FrameReadyNotice::from_bytes(&child.ipc().recv()?)?;
let (header, rgba_pixels) = slot.read_frame()?;
assert_eq!((header.generation, header.width, header.height), (notice.generation, notice.width, notice.height));
// Dropping `child` closes the Job Object (kills the child) and its desktop.
```

```rust
// Content process:
let mut ipc = feather_sandbox::IpcChannel::from_child_env()?;
let mut slot = feather_sandbox::SharedFrameSlot::from_child_env(false)?;
let probe = feather_sandbox::probe_current_process();
assert!(probe.is_app_container && probe.win32k_disabled && probe.acg_enforced);
let hdr = slot.write_frame_with(1920, 1080, 1, |pixels| {
    // Render RGBA8888 directly into mapped shared memory with zero extra copies.
    pixels.fill(0xFF);
})?;
ipc.send(&feather_sandbox::FrameReadyNotice::new(hdr.generation, hdr.width, hdr.height).to_bytes())?;
```

A content process that must draw: `SandboxPolicy::content_process(n).with_win32k_lockdown(false)` (keeps the private desktop).

## Verification

Run from `engine/`, serialized through `target/.cargo_mutex.lock`:

```sh
cargo clippy -p feather-sandbox --all-targets --target-dir target/sandbox -j 1 -- -D warnings
cargo test -p feather-sandbox --target-dir target/sandbox -j 1 -- --test-threads=2 --nocapture
```

Measured on Windows 11 Pro 10.0.26300 (i5-12600KF): **22 unit tests + 15 live integration tests = 37 / 37 passing**, clippy clean with `-D warnings`, zero MSVC `/W4` warnings. Live AppContainer + Low-IL + Win32k-lockdown + ACG zero-copy 1920×1080 RGBA (7.91 MiB) framebuffer round-trip with 16-byte IPC notice completes in ~14 ms (>530 MiB/s debug build) with zero pixel bytes copied over pipes and zero handle leaks across 200 create/duplicate/drop cycles. Each test removes the files it creates in `%USERPROFILE%` and `%TEMP%` (drop guards) and the `Feather.SandboxTest` profile. The window station and desktops go away with their last handle.

## Not done yet

- **Untrusted integrity / deny-only groups:** the lowbox token is Low integrity (Windows forces Low for lowbox tokens: one built from the Medium process token also reported RID 4096) and keeps the user's groups enabled. A Chromium-style lockdown token with `LowerToken()` impersonation is not implemented; see the rationale above.
- **Per-broker window station:** children share the logon session's non-interactive window station (clipboard, atoms) because creating a *named* station is refused to a normal user (`ERROR_ACCESS_DENIED`); desktops are per child.
- **LPAC for per-process containers:** the opt-out of `ALL APPLICATION PACKAGES` is applied by `CreateProcess` only on the `SECURITY_CAPABILITIES` path, so LPAC requires `AppContainer::Named` and a registered profile.
- **Signed-only DLLs and CFG-built binaries:** `block_non_microsoft_binaries` needs signed release builds. CFG and `/CETCOMPAT` need the binaries built with `-C control-flow-guard` and the CET link flag.
- **Async / overlapped IPC:** `IpcChannel` is synchronous blocking pipes (large RGBA framebuffers now move over zero-copy brokered `SharedMemory` / `SharedFrameSlot`).
- **Broker wiring:** ready for `crates/viewer` (`S1b`) and `feather.exe` (`B2`).
