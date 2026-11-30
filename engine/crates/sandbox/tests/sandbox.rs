//! Live Windows kernel-verified integration tests for `feather-sandbox`.
//!
//! Each test spawns `examples/sandbox_probe.exe` inside a real Windows sandbox
//! and verifies kernel enforcement of the AppContainer (no user files, no
//! network, no other processes), the private desktop, Win32k lockdown, ACG,
//! child-process blocking, Low-Integrity restricted tokens, Job Object memory
//! caps, kill-on-close, and framed IPC. Every file and profile a test creates
//! is removed by a drop guard, even when the test fails.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use feather_sandbox::{
    ALL_APPLICATION_PACKAGES_SID, AppContainer, AppContainerProfile, ERROR_ACCESS_DENIED,
    ERROR_CHILD_PROCESS_BLOCKED, ERROR_DYNAMIC_CODE_BLOCKED, IpcError, PROCESS_DUP_HANDLE,
    PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    PROCESS_VM_READ, PROCESS_VM_WRITE, SECURITY_MANDATORY_LOW_RID, SandboxPolicy, SandboxedProcess,
    UserCall, attempt_find_window, delete_app_container_profile, grant_read, is_process_alive,
};

/// The only AppContainer profile these tests register; always deleted.
const TEST_PROFILE_NAME: &str = "Feather.SandboxTest";

static FILE_SERIAL: AtomicU32 = AtomicU32::new(0);

/// A file the parent creates for a test, deleted on drop.
struct TempFile(PathBuf);

impl TempFile {
    fn create(dir: &Path, contents: &str) -> Self {
        let serial = FILE_SERIAL.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!(
            "feather_sandbox_probe_{}_{serial}.txt",
            std::process::id()
        ));
        std::fs::write(&path, contents).expect("create probe file");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn user_profile_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("USERPROFILE").expect("USERPROFILE is set"))
}

fn reply_str(child: &mut SandboxedProcess, cmd: &str) -> String {
    String::from_utf8(send_and_recv(child, cmd.as_bytes())).expect("utf8 reply")
}

fn probe_exe_path() -> PathBuf {
    let current = std::env::current_exe().expect("locate current test executable");
    // Integration test binaries live in `<target_dir>/<profile>/deps/sandbox-*.exe`;
    // examples live in `<target_dir>/<profile>/examples/sandbox_probe.exe`.
    let candidates = [
        current
            .parent()
            .and_then(|p| p.parent())
            .map(|p| p.join("examples").join("sandbox_probe.exe")),
        current
            .parent()
            .map(|p| p.join("examples").join("sandbox_probe.exe")),
    ];
    for candidate in candidates.into_iter().flatten() {
        if candidate.is_file() {
            return candidate;
        }
    }
    panic!(
        "sandbox_probe.exe not found next to {}; build it first with:\n\
         cargo build -p feather-sandbox --example sandbox_probe --target-dir target/sandbox -j 1",
        current.display()
    );
}

fn parse_kv(bytes: &[u8]) -> HashMap<String, String> {
    let text = std::str::from_utf8(bytes).expect("probe response is UTF-8");
    text.lines()
        .filter_map(|line| {
            let (k, v) = line.split_once('=')?;
            Some((k.trim().to_string(), v.trim().to_string()))
        })
        .collect()
}

fn send_and_recv(child: &mut SandboxedProcess, cmd: &[u8]) -> Vec<u8> {
    if let Err(err) = child.ipc().send(cmd) {
        let code = child.wait_timeout(Duration::from_secs(2)).ok().flatten();
        panic!(
            "ipc send failed: {err} (child exit_code={code:?}, hex={:#010x})",
            code.unwrap_or(0)
        );
    }
    match child.ipc().recv() {
        Ok(reply) => reply,
        Err(err) => {
            let code = child.wait_timeout(Duration::from_secs(2)).ok().flatten();
            panic!(
                "ipc recv failed: {err} (child exit_code={code:?}, hex={:#010x})",
                code.unwrap_or(0)
            );
        }
    }
}

fn shutdown_cleanly(mut child: SandboxedProcess) {
    let reply = send_and_recv(&mut child, b"QUIT");
    assert_eq!(reply, b"BYE");
    let exit_code = child
        .wait_timeout(Duration::from_secs(5))
        .expect("wait_timeout")
        .expect("child exited after QUIT");
    assert_eq!(exit_code, 0);
}

#[test]
fn kernel_acg_blocks_rwx_alloc_and_rx_protect() {
    let exe = probe_exe_path();
    let policy = SandboxPolicy::content_process(64 * 1024 * 1024);
    let mut child = SandboxedProcess::spawn(&exe, &[], &policy).expect("spawn sandboxed child");

    let probe = parse_kv(&send_and_recv(&mut child, b"PROBE"));
    assert_eq!(
        probe.get("acg_policy_enabled").map(String::as_str),
        Some("1"),
        "ProcessDynamicCodePolicy should report ProhibitDynamicCode enabled: {probe:?}"
    );
    assert_eq!(
        probe.get("acg_enforced").map(String::as_str),
        Some("1"),
        "ACG should be kernel-enforced: {probe:?}"
    );
    assert_eq!(
        probe.get("acg_error_code").map(String::as_str),
        Some(ERROR_DYNAMIC_CODE_BLOCKED.to_string().as_str()),
        "VirtualAlloc(RWX) should return ERROR_DYNAMIC_CODE_BLOCKED (1655): {probe:?}"
    );
    assert_eq!(
        probe.get("strict_handle_checks").map(String::as_str),
        Some("1"),
        "strict handle checks should be active: {probe:?}"
    );
    assert_eq!(
        probe.get("extension_points_disabled").map(String::as_str),
        Some("1"),
        "extension points should be disabled: {probe:?}"
    );

    // Explicitly exercise VirtualAlloc(PAGE_EXECUTE_READWRITE) inside the child.
    let rwx = send_and_recv(&mut child, b"TRY_RWX");
    let rwx_str = std::str::from_utf8(&rwx).expect("utf8");
    assert_eq!(
        rwx_str,
        format!("ERR:{ERROR_DYNAMIC_CODE_BLOCKED}"),
        "kernel ACG must block VirtualAlloc(PAGE_EXECUTE_READWRITE) with 1655"
    );

    // Explicitly exercise VirtualProtect(RW -> RX) inside the child.
    let rx = send_and_recv(&mut child, b"TRY_RX_PROTECT");
    let rx_str = std::str::from_utf8(&rx).expect("utf8");
    assert_eq!(
        rx_str,
        format!("ERR:{ERROR_DYNAMIC_CODE_BLOCKED}"),
        "kernel ACG must block VirtualProtect(RW->RX) with 1655"
    );

    // Contrast: with minimal policy (ACG disabled), VirtualAlloc(RWX) succeeds.
    let minimal = SandboxPolicy::minimal();
    let mut unsandboxed =
        SandboxedProcess::spawn(&exe, &[], &minimal).expect("spawn minimal child");
    let minimal_rwx = send_and_recv(&mut unsandboxed, b"TRY_RWX");
    assert_eq!(
        minimal_rwx, b"OK",
        "without ACG, VirtualAlloc(RWX) should succeed as control baseline"
    );
    shutdown_cleanly(unsandboxed);
    shutdown_cleanly(child);
}

#[test]
fn child_process_spawning_is_blocked_by_kernel() {
    let exe = probe_exe_path();
    let policy = SandboxPolicy::content_process(64 * 1024 * 1024);
    let mut child = SandboxedProcess::spawn(&exe, &[], &policy).expect("spawn sandboxed child");

    let probe = parse_kv(&send_and_recv(&mut child, b"PROBE"));
    assert_eq!(
        probe.get("child_process_restricted").map(String::as_str),
        Some("1"),
        "ProcessChildProcessPolicy should report NoChildProcessCreation: {probe:?}"
    );

    let spawn_reply = send_and_recv(&mut child, b"TRY_SPAWN_CMD");
    let spawn_str = std::str::from_utf8(&spawn_reply).expect("utf8");
    assert!(
        spawn_str.starts_with("ERR:"),
        "spawning cmd.exe inside sandbox must fail, got {spawn_str:?}"
    );
    let err_code: u32 = spawn_str
        .trim_start_matches("ERR:")
        .parse()
        .expect("numeric Win32 error code");
    assert!(
        err_code == ERROR_CHILD_PROCESS_BLOCKED || err_code == ERROR_ACCESS_DENIED,
        "expected ERROR_CHILD_PROCESS_BLOCKED (367) or ERROR_ACCESS_DENIED (5), got {err_code}"
    );
    eprintln!("[sandbox test] blocked cmd.exe spawn with Win32 error {err_code}");

    // Control baseline: with minimal policy (child-process blocking disabled),
    // spawning a suspended cmd.exe succeeds (and immediately terminates it).
    let minimal = SandboxPolicy::minimal();
    let mut unsandboxed =
        SandboxedProcess::spawn(&exe, &[], &minimal).expect("spawn minimal child");
    assert_eq!(send_and_recv(&mut unsandboxed, b"TRY_SPAWN_CMD"), b"OK");
    shutdown_cleanly(unsandboxed);

    shutdown_cleanly(child);
}

#[test]
fn low_integrity_restricted_token_enforces_low_rid_and_blocks_medium_writes() {
    let exe = probe_exe_path();
    let policy = SandboxPolicy::content_process(64 * 1024 * 1024);
    let mut child = SandboxedProcess::spawn(&exe, &[], &policy).expect("spawn sandboxed child");

    let probe = parse_kv(&send_and_recv(&mut child, b"PROBE"));
    let rid: u32 = probe
        .get("integrity_rid")
        .expect("integrity_rid")
        .parse()
        .expect("u32 rid");
    assert_eq!(
        rid, SECURITY_MANDATORY_LOW_RID,
        "child must run at SECURITY_MANDATORY_LOW_RID (0x1000 = 4096), got 0x{rid:x}"
    );

    // Create a fresh Medium-integrity directory under %TEMP% owned by the parent.
    let probe_dir = std::env::temp_dir().join(format!(
        "feather_sandbox_low_il_test_{}_{}",
        std::process::id(),
        child.pid()
    ));
    std::fs::create_dir_all(&probe_dir).expect("create temp probe dir");
    let target_file = probe_dir.join("escape_attempt.txt");
    let cmd = format!("TRY_WRITE_FILE:{}", target_file.display());

    let write_reply = send_and_recv(&mut child, cmd.as_bytes());
    let write_str = std::str::from_utf8(&write_reply).expect("utf8");
    assert_eq!(
        write_str,
        format!("ERR:{ERROR_ACCESS_DENIED}"),
        "Low-Integrity child must be denied write to Medium-Integrity %TEMP% with ERROR_ACCESS_DENIED (5)"
    );
    assert!(
        !target_file.exists(),
        "denied write must not have created target file"
    );

    let _ = std::fs::remove_dir_all(&probe_dir);
    shutdown_cleanly(child);
}

#[test]
fn job_object_ipc_roundtrip_and_kill_on_close_leave_zero_orphans() {
    let exe = probe_exe_path();
    let policy = SandboxPolicy::content_process(128 * 1024 * 1024);
    let args = ["alpha", "two words", r#"quoted "arg""#];
    let mut child = SandboxedProcess::spawn(&exe, &args, &policy).expect("spawn sandboxed child");

    // 1. Verify Job membership, double-take IPC guard under strict handle
    //    checks, and command-line quoting round-trip.
    let probe = parse_kv(&send_and_recv(&mut child, b"PROBE"));
    assert_eq!(probe.get("in_job").map(String::as_str), Some("1"));
    assert_eq!(
        send_and_recv(&mut child, b"DOUBLE_TAKE_IPC"),
        b"ALREADY_TAKEN"
    );
    assert_eq!(
        send_and_recv(&mut child, b"ARGS"),
        b"alpha|two words|quoted \"arg\""
    );

    // 2. Verify small + 1 MiB framed IPC round-trips and measure throughput.
    assert_eq!(send_and_recv(&mut child, b"PING"), b"PONG");
    assert_eq!(send_and_recv(&mut child, b"ECHO:"), b"");
    assert_eq!(
        send_and_recv(&mut child, b"ECHO:feather-ipc"),
        b"feather-ipc"
    );

    let one_mib_len = 1024 * 1024;
    let mut echo_cmd = Vec::with_capacity(5 + one_mib_len);
    echo_cmd.extend_from_slice(b"ECHO:");
    for i in 0..one_mib_len {
        echo_cmd.push((i.wrapping_mul(31) & 0xFF) as u8);
    }
    let start = Instant::now();
    let echoed = send_and_recv(&mut child, &echo_cmd);
    let elapsed = start.elapsed();
    assert_eq!(echoed.len(), one_mib_len);
    assert_eq!(echoed.as_slice(), &echo_cmd[5..]);
    eprintln!(
        "[sandbox test] 1 MiB IPC round-trip (2 MiB total over pipes) in {:.2} ms",
        elapsed.as_secs_f64() * 1000.0
    );

    // 3. Verify memory_usage() reports live process & job counters.
    let mem = child.memory_usage().expect("memory_usage");
    assert!(mem.private_bytes > 0, "private_bytes should be > 0");
    assert!(
        mem.peak_private_bytes >= mem.private_bytes,
        "peak_private_bytes ({}) >= private_bytes ({})",
        mem.peak_private_bytes,
        mem.private_bytes
    );
    assert!(mem.working_set_bytes > 0, "working_set_bytes should be > 0");
    assert_eq!(child.try_wait().expect("try_wait"), None);

    // 4. Put the child into a 60-second sleep, then DROP `SandboxedProcess`.
    //    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE must terminate it immediately!
    let pid = child.pid();
    assert!(is_process_alive(pid));
    let sleep_ack = send_and_recv(&mut child, b"SLEEP:60000");
    assert_eq!(sleep_ack, b"SLEEPING");
    assert!(is_process_alive(pid));

    let drop_start = Instant::now();
    drop(child);
    let drop_elapsed = drop_start.elapsed();

    assert!(
        !is_process_alive(pid),
        "dropping SandboxedProcess must kill sleeping child PID {pid} via KILL_ON_JOB_CLOSE"
    );
    assert!(
        drop_elapsed < Duration::from_secs(2),
        "kill-on-close took too long: {drop_elapsed:?}"
    );
    eprintln!(
        "[sandbox test] kill-on-close terminated sleeping PID {pid} in {:.2} ms",
        drop_elapsed.as_secs_f64() * 1000.0
    );
}

#[test]
fn job_memory_limit_blocks_over_budget_allocation_cleanly() {
    let exe = probe_exe_path();
    // 32 MiB hard per-process private memory cap.
    let limit = 32 * 1024 * 1024;
    let policy = SandboxPolicy::content_process(limit);
    let mut child = SandboxedProcess::spawn(&exe, &[], &policy).expect("spawn memory-capped child");

    // A single 64 MiB allocation exceeds the 32 MiB Job cap -> kernel rejects
    // commitment and Rust's try_reserve_exact fails cleanly with OOM.
    let big = send_and_recv(&mut child, b"TRY_ALLOC:67108864");
    assert_eq!(
        big, b"OOM",
        "64 MiB allocation under 32 MiB Job cap must fail cleanly with OOM"
    );

    // Incremental 4 MiB chunks up to 64 MiB (16 chunks) must hit OOM strictly
    // below the 32 MiB cap while keeping both child and parent healthy.
    let steps = send_and_recv(&mut child, b"ALLOC_STEPS:4194304:16");
    let steps_str = std::str::from_utf8(&steps).expect("utf8");
    assert!(
        steps_str.starts_with("OOM:"),
        "incremental allocations must hit Job memory cap cleanly, got {steps_str:?}"
    );
    let allocated: usize = steps_str
        .trim_start_matches("OOM:")
        .parse()
        .expect("bytes allocated before OOM");
    assert!(
        allocated < limit,
        "allocated {allocated} bytes should stay below 32 MiB cap ({limit})"
    );
    eprintln!(
        "[sandbox test] 32 MiB Job cap stopped incremental allocation cleanly at {} MiB",
        allocated / (1024 * 1024)
    );

    // Child is still responsive after hitting OOM cleanly.
    assert_eq!(send_and_recv(&mut child, b"PING"), b"PONG");
    shutdown_cleanly(child);
}

#[test]
fn explicit_kill_terminates_sleeping_child_and_closes_ipc() {
    let exe = probe_exe_path();
    let policy = SandboxPolicy::content_process(64 * 1024 * 1024);
    let mut child = SandboxedProcess::spawn(&exe, &[], &policy).expect("spawn child");

    let pid = child.pid();
    assert_eq!(send_and_recv(&mut child, b"SLEEP:60000"), b"SLEEPING");
    assert!(is_process_alive(pid));

    child.kill().expect("kill child");
    assert!(!is_process_alive(pid));

    let exit_code = child
        .try_wait()
        .expect("try_wait after kill")
        .expect("killed child must have exited");
    assert_ne!(exit_code, 0);
    assert_eq!(child.ipc().recv(), Err(IpcError::Closed));
}

#[test]
fn app_container_blocks_reading_a_file_in_the_user_profile() {
    let exe = probe_exe_path();
    let secret = TempFile::create(&user_profile_dir(), "feather-user-secret");
    let cmd = format!("TRY_READ_FILE:{}", secret.path().display());

    // The content process cannot read the file: its DACL (inherited from
    // %USERPROFILE%) grants the user, SYSTEM and Administrators, never the
    // child's package SID.
    let policy = SandboxPolicy::content_process(64 * 1024 * 1024);
    let mut child = SandboxedProcess::spawn(&exe, &[], &policy).expect("spawn sandboxed child");
    let sid = child
        .app_container_sid()
        .expect("content process has a package SID")
        .to_string();
    assert!(sid.starts_with("S-1-15-2-"), "{sid}");
    let probe = parse_kv(&send_and_recv(&mut child, b"PROBE"));
    assert_eq!(probe.get("is_app_container").map(String::as_str), Some("1"));
    assert_eq!(probe.get("app_container_sid"), Some(&sid));
    assert_eq!(
        reply_str(&mut child, &cmd),
        format!("ERR:{ERROR_ACCESS_DENIED}"),
        "AppContainer child must not read a file in %USERPROFILE%"
    );

    // Control: the same policy without the AppContainer (Low integrity and a
    // restricted token alone) can still READ it, which is the gap this layer
    // closes: integrity levels only stop writes up.
    let no_container = policy.with_app_container(AppContainer::Disabled);
    let mut low_only = SandboxedProcess::spawn(&exe, &[], &no_container).expect("spawn control");
    assert_eq!(reply_str(&mut low_only, &cmd), "OK:feather-user-secret");
    shutdown_cleanly(low_only);

    // Brokered grant: once the parent adds the child's SID to this one file's
    // DACL, the child can read exactly that file.
    grant_read(secret.path(), &sid).expect("grant the child's SID read access");
    assert_eq!(reply_str(&mut child, &cmd), "OK:feather-user-secret");
    shutdown_cleanly(child);
}

#[test]
fn app_container_blocks_tcp_connections_to_loopback() {
    let exe = probe_exe_path();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback listener");
    let addr = listener.local_addr().expect("listener address");
    let cmd = format!("TRY_CONNECT:{addr}");

    let policy = SandboxPolicy::content_process(64 * 1024 * 1024);
    let mut child = SandboxedProcess::spawn(&exe, &[], &policy).expect("spawn sandboxed child");
    let reply = reply_str(&mut child, &cmd);
    assert!(
        reply.starts_with("ERR:"),
        "AppContainer child must not connect to {addr}, got {reply:?}"
    );
    eprintln!("[sandbox test] AppContainer TCP connect to {addr} refused: {reply}");
    shutdown_cleanly(child);

    // Control: without the AppContainer the Low-integrity child connects.
    let no_container = policy.with_app_container(AppContainer::Disabled);
    let mut low_only = SandboxedProcess::spawn(&exe, &[], &no_container).expect("spawn control");
    assert_eq!(reply_str(&mut low_only, &cmd), "OK");
    shutdown_cleanly(low_only);
    drop(listener);
}

#[test]
fn sandboxed_child_cannot_open_the_parent_process() {
    let exe = probe_exe_path();
    let parent = std::process::id();
    let accesses = [
        ("query_limited", PROCESS_QUERY_LIMITED_INFORMATION),
        ("vm_read", PROCESS_VM_READ | PROCESS_QUERY_INFORMATION),
        ("vm_write", PROCESS_VM_WRITE),
        ("dup_handle", PROCESS_DUP_HANDLE),
        ("terminate", PROCESS_TERMINATE),
    ];

    let policy = SandboxPolicy::content_process(64 * 1024 * 1024);
    let mut child = SandboxedProcess::spawn(&exe, &[], &policy).expect("spawn sandboxed child");
    for (name, access) in accesses {
        assert_eq!(
            reply_str(&mut child, &format!("TRY_OPEN_PROCESS:{parent}:{access}")),
            format!("ERR:{ERROR_ACCESS_DENIED}"),
            "sandboxed child must not open its parent for {name}"
        );
    }
    shutdown_cleanly(child);

    // Control: an unsandboxed child opens the parent for every right.
    let mut open = SandboxedProcess::spawn(&exe, &[], &SandboxPolicy::minimal()).expect("spawn");
    for (name, access) in accesses {
        assert_eq!(
            reply_str(&mut open, &format!("TRY_OPEN_PROCESS:{parent}:{access}")),
            "OK",
            "control child should open its parent for {name}"
        );
    }
    shutdown_cleanly(open);
}

#[test]
fn win32k_lockdown_and_private_desktop_keep_the_child_off_the_users_desktop() {
    let exe = probe_exe_path();
    let policy = SandboxPolicy::content_process(64 * 1024 * 1024);
    let parent_sees_taskbar = attempt_find_window("Shell_TrayWnd") == UserCall::Succeeded;

    // 1. Default content process: its own desktop, and no win32k at all.
    let mut locked = SandboxedProcess::spawn(&exe, &[], &policy).expect("spawn sandboxed child");
    let desktop = locked
        .desktop()
        .expect("content process has a private desktop")
        .to_string();
    assert!(
        !desktop.eq_ignore_ascii_case(r"WinSta0\Default"),
        "private desktop must not be the user's: {desktop}"
    );
    let probe = parse_kv(&send_and_recv(&mut locked, b"PROBE"));
    assert_eq!(probe.get("desktop"), Some(&desktop));
    assert_eq!(probe.get("win32k_disabled").map(String::as_str), Some("1"));
    for cmd in [
        "TRY_FIND_WINDOW:Shell_TrayWnd",
        "TRY_OPEN_WINSTA:WinSta0",
        "THREAD_DESKTOP",
    ] {
        let reply = reply_str(&mut locked, cmd);
        assert!(
            reply.starts_with("NOUSER32:"),
            "under Win32k lockdown user32 must not initialise ({cmd}): {reply}"
        );
    }
    shutdown_cleanly(locked);

    // 2. A drawing process (no Win32k lockdown) is connected to its private
    //    desktop, cannot see the user's windows, and cannot open WinSta0.
    let drawing = policy.with_win32k_lockdown(false);
    let mut draw = SandboxedProcess::spawn(&exe, &[], &drawing).expect("spawn drawing child");
    let private_desktop = draw.desktop().expect("private desktop").to_string();
    let desktop_name = private_desktop.rsplit('\\').next().unwrap_or_default();
    assert_eq!(
        reply_str(&mut draw, "THREAD_DESKTOP"),
        format!("OK:{desktop_name}")
    );
    assert_eq!(
        reply_str(&mut draw, "TRY_OPEN_WINSTA:WinSta0"),
        format!("ERR:{ERROR_ACCESS_DENIED}")
    );
    let find = reply_str(&mut draw, "TRY_FIND_WINDOW:Shell_TrayWnd");
    assert!(
        find.starts_with("ERR:"),
        "taskbar must be invisible from the private desktop: {find}"
    );
    shutdown_cleanly(draw);

    // 3. Control: the same drawing process on the user's desktop sees the
    //    taskbar (when there is one, i.e. the tests run in an interactive
    //    session).
    let shared = drawing.with_alternate_desktop(false);
    let mut on_user_desktop = SandboxedProcess::spawn(&exe, &[], &shared).expect("spawn");
    assert_eq!(on_user_desktop.desktop(), None);
    let find = reply_str(&mut on_user_desktop, "TRY_FIND_WINDOW:Shell_TrayWnd");
    if parent_sees_taskbar {
        assert_eq!(
            find, "OK",
            "control child on WinSta0\\Default should see the taskbar"
        );
    } else {
        eprintln!("[sandbox test] no taskbar in this session; skipped the desktop control");
    }
    shutdown_cleanly(on_user_desktop);
}

#[test]
fn content_process_reports_every_exploit_mitigation() {
    let exe = probe_exe_path();
    let policy = SandboxPolicy::content_process(64 * 1024 * 1024);
    let mut child = SandboxedProcess::spawn(&exe, &[], &policy).expect("spawn sandboxed child");
    let probe = parse_kv(&send_and_recv(&mut child, b"PROBE"));
    for key in [
        "is_app_container",
        "win32k_disabled",
        "acg_enforced",
        "child_process_restricted",
        "strict_handle_checks",
        "extension_points_disabled",
        "image_load_no_remote",
        "image_load_no_low_label",
        "image_load_prefer_system32",
        "non_system_fonts_disabled",
        "control_flow_guard",
        "bottom_up_aslr",
        "high_entropy_aslr",
        "force_relocate_images",
        "in_job",
    ] {
        assert_eq!(
            probe.get(key).map(String::as_str),
            Some("1"),
            "{key}: {probe:?}"
        );
    }
    // CET shadow stacks need CPU support (Intel 11th gen / AMD Zen 3 and up).
    eprintln!(
        "[sandbox test] CET user shadow stacks: {}",
        probe
            .get("cet_shadow_stacks")
            .map(String::as_str)
            .unwrap_or("?")
    );
    let privileges: u32 = probe["privilege_count"].parse().expect("privilege_count");
    assert!(
        privileges <= 1,
        "restricted token keeps at most SeChangeNotify: {privileges}"
    );
    shutdown_cleanly(child);

    let mut plain = SandboxedProcess::spawn(&exe, &[], &SandboxPolicy::minimal()).expect("spawn");
    let probe = parse_kv(&send_and_recv(&mut plain, b"PROBE"));
    for key in [
        "is_app_container",
        "win32k_disabled",
        "image_load_no_remote",
        "acg_enforced",
    ] {
        assert_eq!(
            probe.get(key).map(String::as_str),
            Some("0"),
            "{key}: {probe:?}"
        );
    }
    shutdown_cleanly(plain);
}

#[test]
fn named_app_container_profile_and_lpac_then_profile_is_deleted() {
    let exe = probe_exe_path();
    // Start clean in case an earlier run was killed mid-test.
    delete_app_container_profile(TEST_PROFILE_NAME).expect("pre-clean test profile");

    let profile = AppContainerProfile::create(
        TEST_PROFILE_NAME,
        "Feather sandbox test",
        "Created and deleted by feather-sandbox's tests",
    )
    .expect("create test AppContainer profile");
    assert!(!profile.already_existed());
    let named = AppContainer::Named(TEST_PROFILE_NAME);

    // A file granted to ALL APPLICATION PACKAGES only.
    let shared_dir = std::env::temp_dir();
    let shared = TempFile::create(&shared_dir, "granted-to-all-app-packages");
    grant_read(shared.path(), ALL_APPLICATION_PACKAGES_SID).expect("grant ALL APP PACKAGES");
    let cmd = format!("TRY_READ_FILE:{}", shared.path().display());

    let policy = SandboxPolicy::content_process(64 * 1024 * 1024).with_app_container(named);
    let mut child = SandboxedProcess::spawn(&exe, &[], &policy).expect("spawn named child");
    assert_eq!(child.app_container_sid(), Some(profile.sid()));
    let probe = parse_kv(&send_and_recv(&mut child, b"PROBE"));
    assert_eq!(
        probe.get("app_container_sid").map(String::as_str),
        Some(profile.sid())
    );
    assert_eq!(
        reply_str(&mut child, &cmd),
        "OK:granted-to-all-app-packages"
    );
    shutdown_cleanly(child);

    // LPAC: opted out of ALL APPLICATION PACKAGES, so the same file is refused.
    let lpac = policy.with_less_privileged_app_container(true);
    let mut restricted = SandboxedProcess::spawn(&exe, &[], &lpac).expect("spawn LPAC child");
    assert_eq!(
        reply_str(&mut restricted, &cmd),
        format!("ERR:{ERROR_ACCESS_DENIED}")
    );
    assert_eq!(reply_str(&mut restricted, "PING"), "PONG");
    shutdown_cleanly(restricted);

    profile.delete().expect("delete test AppContainer profile");

    // Deleted for real: Windows refuses SECURITY_CAPABILITIES for an
    // unregistered container, and creating the profile again is a fresh
    // create, not "already exists".
    let gone = SandboxedProcess::spawn(&exe, &[], &policy).err();
    assert!(
        matches!(gone, Some(feather_sandbox::Error::Spawn { .. })),
        "spawning a deleted named container must fail: {gone:?}"
    );
    let again = AppContainerProfile::create(TEST_PROFILE_NAME, "Feather sandbox test", "again")
        .expect("re-create test profile");
    assert!(!again.already_existed(), "profile must have been deleted");
    again
        .delete()
        .expect("delete test AppContainer profile again");
}
