//! The only module of `feather-sandbox` that holds `unsafe` code: the C ABI of
//! `native/sandbox.cpp` and thin owned wrappers around the raw pointers and
//! handles it returns. Everything else in the crate is safe Rust.

#![allow(unsafe_code)]

use std::ffi::c_void;

/// Length in UTF-16 units of the fixed text buffers in the C structs
/// (`FEATHER_SANDBOX_TEXT_CAP`).
pub(crate) const TEXT_CAP: usize = 192;

pub(crate) const FEATHER_IPC_OK: i32 = 0;
pub(crate) const FEATHER_IPC_EOF: i32 = 1;
pub(crate) const FEATHER_IPC_PARTIAL_EOF: i32 = 2;
pub(crate) const FEATHER_IPC_INVALID_HANDLE: i32 = 4;

/// FFI layout matching `FeatherSandboxPolicy` in `native/feather_sandbox.h`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct RawSandboxPolicy {
    pub prohibit_dynamic_code: u8,
    pub block_child_processes: u8,
    pub low_integrity_restricted_token: u8,
    pub strict_handle_checks: u8,
    pub disable_extension_points: u8,
    pub block_non_microsoft_binaries: u8,
    pub has_job_memory_limit: u8,
    pub app_container: u8,
    pub less_privileged_app_container: u8,
    pub alternate_desktop: u8,
    pub win32k_lockdown: u8,
    pub image_load_restrictions: u8,
    pub disable_non_system_fonts: u8,
    pub control_flow_guard: u8,
    pub cet_shadow_stacks: u8,
    pub aslr_and_heap_hardening: u8,
    pub job_memory_limit_bytes: usize,
    pub app_container_name: *const u16,
}

#[repr(C)]
struct RawSpawnResult {
    stage: u32,
    error: u32,
    pid: u32,
    process: *mut c_void,
    ipc_read: *mut c_void,
    ipc_write: *mut c_void,
    app_container_sid: [u16; TEXT_CAP],
    desktop: [u16; TEXT_CAP],
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct RawProcessMemory {
    pub private_bytes: usize,
    pub peak_private_bytes: usize,
    pub working_set_bytes: usize,
    pub peak_working_set_bytes: usize,
}

/// FFI layout matching `FeatherSecurityProbe`.
#[repr(C)]
pub(crate) struct RawSecurityProbe {
    pub acg_policy_enabled: u8,
    pub acg_rwx_blocked: u8,
    pub in_job: u8,
    pub child_process_restricted: u8,
    pub strict_handle_checks: u8,
    pub extension_points_disabled: u8,
    pub microsoft_signed_only: u8,
    pub is_app_container: u8,
    pub win32k_disabled: u8,
    pub image_load_no_remote: u8,
    pub image_load_no_low_label: u8,
    pub image_load_prefer_system32: u8,
    pub non_system_fonts_disabled: u8,
    pub control_flow_guard: u8,
    pub cet_shadow_stacks: u8,
    pub bottom_up_aslr: u8,
    pub high_entropy_aslr: u8,
    pub force_relocate_images: u8,
    pub reserved: [u8; 2],
    pub acg_error_code: u32,
    pub integrity_rid: u32,
    pub enabled_group_count: u32,
    pub privilege_count: u32,
    pub app_container_sid: [u16; TEXT_CAP],
    pub desktop: [u16; TEXT_CAP],
}

unsafe extern "C" {
    fn feather_sandbox_spawn(
        exe_path: *const u16,
        command_line: *const u16,
        policy: *const RawSandboxPolicy,
        out: *mut RawSpawnResult,
    ) -> i32;
    fn feather_sandbox_process_destroy(process: *mut c_void);
    fn feather_sandbox_process_wait(
        process: *mut c_void,
        timeout_ms: u32,
        out_exit_code: *mut u32,
        out_error: *mut u32,
    ) -> i32;
    fn feather_sandbox_process_kill(process: *mut c_void, out_error: *mut u32) -> i32;
    fn feather_sandbox_process_memory(process: *mut c_void, out: *mut RawProcessMemory) -> i32;
    fn feather_sandbox_pid_is_alive(pid: u32) -> i32;
    fn feather_sandbox_probe_current(out: *mut RawSecurityProbe);
    fn feather_sandbox_try_virtual_alloc_rwx(out_error: *mut u32) -> i32;
    fn feather_sandbox_try_virtual_protect_rx(out_error: *mut u32) -> i32;
    fn feather_sandbox_try_spawn_child(
        exe_path: *const u16,
        command_line: *const u16,
        out_error: *mut u32,
    ) -> i32;
    fn feather_sandbox_try_open_process(pid: u32, access: u32, out_error: *mut u32) -> i32;
    fn feather_sandbox_try_open_window_station(name: *const u16, out_error: *mut u32) -> i32;
    fn feather_sandbox_try_find_window(class_name: *const u16, out_error: *mut u32) -> i32;
    fn feather_sandbox_thread_desktop_name(name_out: *mut u16, out_error: *mut u32) -> i32;
    fn feather_sandbox_grant_read(path: *const u16, sid: *const u16, out_error: *mut u32) -> i32;
    fn feather_sandbox_app_container_sid(
        name: *const u16,
        sid_out: *mut u16,
        out_error: *mut u32,
    ) -> i32;
    fn feather_sandbox_app_container_profile_create(
        name: *const u16,
        display_name: *const u16,
        description: *const u16,
        sid_out: *mut u16,
        out_error: *mut u32,
    ) -> i32;
    fn feather_sandbox_app_container_profile_delete(name: *const u16, out_error: *mut u32) -> i32;

    fn feather_sandbox_pipe_pair(
        a_read: *mut *mut c_void,
        a_write: *mut *mut c_void,
        b_read: *mut *mut c_void,
        b_write: *mut *mut c_void,
        out_error: *mut u32,
    ) -> i32;
    fn feather_sandbox_validate_pipe_handle(handle: *mut c_void, out_error: *mut u32) -> i32;
    fn feather_sandbox_pipe_read_exact(
        handle: *mut c_void,
        buf: *mut u8,
        len: usize,
        out_error: *mut u32,
    ) -> i32;
    fn feather_sandbox_pipe_write_exact(
        handle: *mut c_void,
        buf: *const u8,
        len: usize,
        out_error: *mut u32,
    ) -> i32;
    fn feather_sandbox_handle_close(handle: *mut c_void);
}

/// Decodes a NUL-terminated fixed UTF-16 buffer.
pub(crate) fn text_from_buf(buf: &[u16]) -> String {
    let end = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn is_nul_terminated(text: &[u16]) -> bool {
    text.last() == Some(&0)
}

/// Owned native process box (`FeatherSandboxProcess`): the process handle,
/// its Job Object, and its private desktop. Dropping it closes the job, which
/// kills the process (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`).
pub(crate) struct NativeProcess(*mut c_void);

// SAFETY: the box holds process-wide kernel handles only; the native
// functions taking it do not rely on thread affinity, and `&mut`/owned access
// from the Rust wrapper prevents concurrent destroy.
unsafe impl Send for NativeProcess {}

impl NativeProcess {
    /// Returns `(rc, exit_code, error)` as `feather_sandbox_process_wait` does.
    pub(crate) fn wait(&self, timeout_ms: u32) -> (i32, u32, u32) {
        let mut exit_code = 0u32;
        let mut err = 0u32;
        // SAFETY: `self.0` is the live box from a successful spawn; the out
        // pointers are valid stack locations.
        let rc =
            unsafe { feather_sandbox_process_wait(self.0, timeout_ms, &mut exit_code, &mut err) };
        (rc, exit_code, err)
    }

    pub(crate) fn kill(&self) -> Result<(), u32> {
        let mut err = 0u32;
        // SAFETY: `self.0` is the live box; `err` is a valid out-pointer.
        let ok = unsafe { feather_sandbox_process_kill(self.0, &mut err) };
        if ok == 0 { Err(err) } else { Ok(()) }
    }

    pub(crate) fn memory(&self) -> Option<RawProcessMemory> {
        let mut raw = RawProcessMemory::default();
        // SAFETY: `self.0` is the live box; `raw` is a valid destination.
        let ok = unsafe { feather_sandbox_process_memory(self.0, &mut raw) };
        if ok == 0 { None } else { Some(raw) }
    }
}

impl Drop for NativeProcess {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` came from `feather_sandbox_spawn` and is
            // destroyed exactly once, here.
            unsafe { feather_sandbox_process_destroy(self.0) };
            self.0 = std::ptr::null_mut();
        }
    }
}

/// An owned Windows pipe handle, closed on drop.
pub(crate) struct PipeHandle(*mut c_void);

// SAFETY: a pipe HANDLE is a process-wide kernel object reference usable from
// any thread; the owning `IpcChannel` takes `&mut self` for I/O.
unsafe impl Send for PipeHandle {}

impl PipeHandle {
    /// Reads exactly `buf.len()` bytes; returns `(status, error)`.
    pub(crate) fn read_exact(&self, buf: &mut [u8]) -> (i32, u32) {
        let mut err = 0u32;
        // SAFETY: `self.0` is an open owned pipe handle and `buf` is valid for
        // writes of `buf.len()` bytes for the duration of the call.
        let status = unsafe {
            feather_sandbox_pipe_read_exact(self.0, buf.as_mut_ptr(), buf.len(), &mut err)
        };
        (status, err)
    }

    /// Writes all of `data`; returns `(status, error)`.
    pub(crate) fn write_all(&self, data: &[u8]) -> (i32, u32) {
        let mut err = 0u32;
        // SAFETY: `self.0` is an open owned pipe handle and `data` is valid
        // for reads of `data.len()` bytes for the duration of the call.
        let status = unsafe {
            feather_sandbox_pipe_write_exact(self.0, data.as_ptr(), data.len(), &mut err)
        };
        (status, err)
    }

    /// Adopts an inherited pipe handle value after checking it really is an
    /// open pipe (and clearing its inherit flag).
    ///
    /// The caller must make sure each inherited value is adopted at most once
    /// per process, so it is never closed twice.
    pub(crate) fn adopt_inherited(value: usize) -> Result<Self, u32> {
        let ptr = value as *mut c_void;
        let mut err = 0u32;
        // SAFETY: the validator only queries `GetFileType` and the inherit
        // flag; it never closes or dereferences `ptr` as memory.
        let ok = unsafe { feather_sandbox_validate_pipe_handle(ptr, &mut err) };
        if ok == 0 { Err(err) } else { Ok(Self(ptr)) }
    }
}

impl Drop for PipeHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is uniquely owned and closed exactly once.
            unsafe { feather_sandbox_handle_close(self.0) };
            self.0 = std::ptr::null_mut();
        }
    }
}

/// Successful spawn: the process box, the parent's pipe ends, and what the
/// native layer set up.
pub(crate) struct Spawned {
    pub process: NativeProcess,
    pub pid: u32,
    pub ipc_read: PipeHandle,
    pub ipc_write: PipeHandle,
    pub app_container_sid: String,
    pub desktop: String,
}

/// Calls `feather_sandbox_spawn`. On failure returns `(stage, error)`.
///
/// `exe` and `cmd` must be NUL-terminated UTF-16; `policy.app_container_name`
/// must be null or point at a NUL-terminated buffer that outlives the call.
pub(crate) fn spawn(
    exe: &[u16],
    cmd: &[u16],
    policy: &RawSandboxPolicy,
) -> Result<Spawned, (u32, u32)> {
    if !is_nul_terminated(exe) || !is_nul_terminated(cmd) {
        return Err((1, 87));
    }
    let mut out = RawSpawnResult {
        stage: 0,
        error: 0,
        pid: 0,
        process: std::ptr::null_mut(),
        ipc_read: std::ptr::null_mut(),
        ipc_write: std::ptr::null_mut(),
        app_container_sid: [0; TEXT_CAP],
        desktop: [0; TEXT_CAP],
    };
    // SAFETY: `exe` and `cmd` are NUL-terminated (checked above) and live for
    // the synchronous call; `policy` and `out` are valid references; the
    // caller guarantees the policy's name pointer contract.
    let ok = unsafe { feather_sandbox_spawn(exe.as_ptr(), cmd.as_ptr(), policy, &mut out) };
    if ok == 0 {
        return Err((out.stage, out.error));
    }
    Ok(Spawned {
        process: NativeProcess(out.process),
        pid: out.pid,
        // On success the native layer hands over unique ownership of both
        // parent pipe ends.
        ipc_read: PipeHandle(out.ipc_read),
        ipc_write: PipeHandle(out.ipc_write),
        app_container_sid: text_from_buf(&out.app_container_sid),
        desktop: text_from_buf(&out.desktop),
    })
}

/// Creates two connected anonymous pipe pairs: `(a_read, a_write, b_read, b_write)`.
pub(crate) fn pipe_pair() -> Result<(PipeHandle, PipeHandle, PipeHandle, PipeHandle), u32> {
    let mut a_read = std::ptr::null_mut();
    let mut a_write = std::ptr::null_mut();
    let mut b_read = std::ptr::null_mut();
    let mut b_write = std::ptr::null_mut();
    let mut err = 0u32;
    // SAFETY: all out-pointers are valid stack addresses.
    let ok = unsafe {
        feather_sandbox_pipe_pair(
            &mut a_read,
            &mut a_write,
            &mut b_read,
            &mut b_write,
            &mut err,
        )
    };
    if ok == 0 {
        return Err(err);
    }
    Ok((
        PipeHandle(a_read),
        PipeHandle(a_write),
        PipeHandle(b_read),
        PipeHandle(b_write),
    ))
}

pub(crate) fn probe_current() -> RawSecurityProbe {
    let mut raw = RawSecurityProbe {
        acg_policy_enabled: 0,
        acg_rwx_blocked: 0,
        in_job: 0,
        child_process_restricted: 0,
        strict_handle_checks: 0,
        extension_points_disabled: 0,
        microsoft_signed_only: 0,
        is_app_container: 0,
        win32k_disabled: 0,
        image_load_no_remote: 0,
        image_load_no_low_label: 0,
        image_load_prefer_system32: 0,
        non_system_fonts_disabled: 0,
        control_flow_guard: 0,
        cet_shadow_stacks: 0,
        bottom_up_aslr: 0,
        high_entropy_aslr: 0,
        force_relocate_images: 0,
        reserved: [0; 2],
        acg_error_code: 0,
        integrity_rid: 0,
        enabled_group_count: 0,
        privilege_count: 0,
        app_container_sid: [0; TEXT_CAP],
        desktop: [0; TEXT_CAP],
    };
    // SAFETY: `raw` is a valid, fully initialised destination.
    unsafe { feather_sandbox_probe_current(&mut raw) };
    raw
}

fn status_result(ok: i32, err: u32) -> Result<(), u32> {
    if ok != 0 { Ok(()) } else { Err(err) }
}

pub(crate) fn try_virtual_alloc_rwx() -> Result<(), u32> {
    let mut err = 0u32;
    // SAFETY: `err` is a valid out-pointer.
    let ok = unsafe { feather_sandbox_try_virtual_alloc_rwx(&mut err) };
    status_result(ok, err)
}

pub(crate) fn try_virtual_protect_rx() -> Result<(), u32> {
    let mut err = 0u32;
    // SAFETY: `err` is a valid out-pointer.
    let ok = unsafe { feather_sandbox_try_virtual_protect_rx(&mut err) };
    status_result(ok, err)
}

pub(crate) fn try_spawn_child(exe: &[u16], cmd: &[u16]) -> Result<(), u32> {
    if !is_nul_terminated(exe) || !is_nul_terminated(cmd) {
        return Err(87);
    }
    let mut err = 0u32;
    // SAFETY: both buffers are NUL-terminated UTF-16 (checked above).
    let ok = unsafe { feather_sandbox_try_spawn_child(exe.as_ptr(), cmd.as_ptr(), &mut err) };
    status_result(ok, err)
}

pub(crate) fn try_open_process(pid: u32, access: u32) -> Result<(), u32> {
    let mut err = 0u32;
    // SAFETY: plain integers in, a valid out-pointer.
    let ok = unsafe { feather_sandbox_try_open_process(pid, access, &mut err) };
    status_result(ok, err)
}

/// Returns `(rc, error)`: 1 opened, 0 denied, -1 user32 unavailable.
pub(crate) fn try_open_window_station(name: &[u16]) -> (i32, u32) {
    if !is_nul_terminated(name) {
        return (0, 87);
    }
    let mut err = 0u32;
    // SAFETY: `name` is NUL-terminated UTF-16 (checked above).
    let rc = unsafe { feather_sandbox_try_open_window_station(name.as_ptr(), &mut err) };
    (rc, err)
}

/// Returns `(rc, error)`: 1 found, 0 not found, -1 user32 unavailable.
pub(crate) fn try_find_window(class_name: &[u16]) -> (i32, u32) {
    if !is_nul_terminated(class_name) {
        return (0, 87);
    }
    let mut err = 0u32;
    // SAFETY: `class_name` is NUL-terminated UTF-16 (checked above).
    let rc = unsafe { feather_sandbox_try_find_window(class_name.as_ptr(), &mut err) };
    (rc, err)
}

/// Returns `(rc, name, error)`: 1 ok, 0 failed, -1 user32 unavailable.
pub(crate) fn thread_desktop_name() -> (i32, String, u32) {
    let mut buf = [0u16; TEXT_CAP];
    let mut err = 0u32;
    // SAFETY: `buf` has the TEXT_CAP capacity the native function writes at
    // most; `err` is a valid out-pointer.
    let rc = unsafe { feather_sandbox_thread_desktop_name(buf.as_mut_ptr(), &mut err) };
    (rc, text_from_buf(&buf), err)
}

pub(crate) fn grant_read(path: &[u16], sid: &[u16]) -> Result<(), u32> {
    if !is_nul_terminated(path) || !is_nul_terminated(sid) {
        return Err(87);
    }
    let mut err = 0u32;
    // SAFETY: both buffers are NUL-terminated UTF-16 (checked above).
    let ok = unsafe { feather_sandbox_grant_read(path.as_ptr(), sid.as_ptr(), &mut err) };
    status_result(ok, err)
}

pub(crate) fn app_container_sid(name: &[u16]) -> Result<String, u32> {
    if !is_nul_terminated(name) {
        return Err(87);
    }
    let mut buf = [0u16; TEXT_CAP];
    let mut err = 0u32;
    // SAFETY: `name` is NUL-terminated; `buf` has the TEXT_CAP capacity the
    // native function writes at most.
    let ok =
        unsafe { feather_sandbox_app_container_sid(name.as_ptr(), buf.as_mut_ptr(), &mut err) };
    if ok == 0 {
        Err(err)
    } else {
        Ok(text_from_buf(&buf))
    }
}

/// Returns `(status, sid)`: status 1 created, 2 already existed.
pub(crate) fn app_container_profile_create(
    name: &[u16],
    display: &[u16],
    description: &[u16],
) -> Result<(i32, String), u32> {
    if !is_nul_terminated(name) || !is_nul_terminated(display) || !is_nul_terminated(description) {
        return Err(87);
    }
    let mut buf = [0u16; TEXT_CAP];
    let mut err = 0u32;
    // SAFETY: all strings are NUL-terminated; `buf` has TEXT_CAP capacity.
    let rc = unsafe {
        feather_sandbox_app_container_profile_create(
            name.as_ptr(),
            display.as_ptr(),
            description.as_ptr(),
            buf.as_mut_ptr(),
            &mut err,
        )
    };
    if rc == 0 {
        Err(err)
    } else {
        Ok((rc, text_from_buf(&buf)))
    }
}

pub(crate) fn app_container_profile_delete(name: &[u16]) -> Result<(), u32> {
    if !is_nul_terminated(name) {
        return Err(87);
    }
    let mut err = 0u32;
    // SAFETY: `name` is NUL-terminated UTF-16 (checked above).
    let ok = unsafe { feather_sandbox_app_container_profile_delete(name.as_ptr(), &mut err) };
    status_result(ok, err)
}

pub(crate) fn pid_is_alive(pid: u32) -> bool {
    // SAFETY: pure Win32 PID query with no pointer arguments.
    unsafe { feather_sandbox_pid_is_alive(pid) != 0 }
}
