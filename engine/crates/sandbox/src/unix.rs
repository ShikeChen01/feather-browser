//! Unix (Linux + macOS) FFI bindings to `native/sandbox_unix.cpp`.
//!
//! All `unsafe` code on Unix lives in this module with explicit `// SAFETY:`
//! invariants. Every other module in `feather-sandbox` remains `#![deny(unsafe_code)]`.

#![allow(unsafe_code)]

use std::ffi::{CStr, CString, c_char, c_int, c_void};

/// Maximum extra inheritable handles per spawned child
/// (`FEATHER_UNIX_MAX_EXTRA_HANDLES`).
pub(crate) const MAX_EXTRA_HANDLES: usize = 32;

/// Maximum extra environment pairs per spawned child
/// (`FEATHER_UNIX_MAX_EXTRA_ENV`).
pub(crate) const MAX_EXTRA_ENV: usize = 64;

pub(crate) const FEATHER_IPC_OK: i32 = 0;
pub(crate) const FEATHER_IPC_EOF: i32 = 1;
pub(crate) const FEATHER_IPC_PARTIAL_EOF: i32 = 2;
pub(crate) const FEATHER_IPC_INVALID_HANDLE: i32 = 4;

pub(crate) const FEATHER_SHM_OK: i32 = 0;
pub(crate) const FEATHER_SHM_INVALID_ARG: i32 = 1;
pub(crate) const FEATHER_SHM_INVALID_HANDLE: i32 = 2;
pub(crate) const FEATHER_SHM_CREATE_FAILED: i32 = 3;
pub(crate) const FEATHER_SHM_MAP_FAILED: i32 = 4;
pub(crate) const FEATHER_SHM_SIZE_MISMATCH: i32 = 5;
pub(crate) const FEATHER_SHM_DUPLICATE_FAILED: i32 = 6;

/// Policy layout shared with `policy.rs::to_raw()`.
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
struct RawUnixPolicy {
    prohibit_dynamic_code: u8,
    block_child_processes: u8,
    low_integrity_restricted_token: u8,
    strict_handle_checks: u8,
    disable_extension_points: u8,
    block_non_microsoft_binaries: u8,
    has_job_memory_limit: u8,
    app_container: u8,
    less_privileged_app_container: u8,
    alternate_desktop: u8,
    win32k_lockdown: u8,
    image_load_restrictions: u8,
    disable_non_system_fonts: u8,
    control_flow_guard: u8,
    cet_shadow_stacks: u8,
    aslr_and_heap_hardening: u8,
    job_memory_limit_bytes: usize,
}

impl From<&RawSandboxPolicy> for RawUnixPolicy {
    fn from(p: &RawSandboxPolicy) -> Self {
        Self {
            prohibit_dynamic_code: p.prohibit_dynamic_code,
            block_child_processes: p.block_child_processes,
            low_integrity_restricted_token: p.low_integrity_restricted_token,
            strict_handle_checks: p.strict_handle_checks,
            disable_extension_points: p.disable_extension_points,
            block_non_microsoft_binaries: p.block_non_microsoft_binaries,
            has_job_memory_limit: p.has_job_memory_limit,
            app_container: p.app_container,
            less_privileged_app_container: p.less_privileged_app_container,
            alternate_desktop: p.alternate_desktop,
            win32k_lockdown: p.win32k_lockdown,
            image_load_restrictions: p.image_load_restrictions,
            disable_non_system_fonts: p.disable_non_system_fonts,
            control_flow_guard: p.control_flow_guard,
            cet_shadow_stacks: p.cet_shadow_stacks,
            aslr_and_heap_hardening: p.aslr_and_heap_hardening,
            job_memory_limit_bytes: p.job_memory_limit_bytes,
        }
    }
}

#[repr(C)]
struct RawUnixExtraHandle {
    source_fd: c_int,
    read_only: u8,
    reserved: [u8; 3],
    byte_size: usize,
    handle_env: *const c_char,
    size_env: *const c_char,
}

#[repr(C)]
struct RawUnixEnvPair {
    key: *const c_char,
    value: *const c_char,
}

#[repr(C)]
struct RawUnixSpawnOptions {
    extra_handles: *const RawUnixExtraHandle,
    extra_handle_count: usize,
    extra_env: *const RawUnixEnvPair,
    extra_env_count: usize,
}

#[repr(C)]
struct RawUnixShmMapping {
    fd: c_int,
    read_only: u8,
    reserved: [u8; 3],
    view: *mut c_void,
    size: usize,
}

#[repr(C)]
struct RawUnixSpawnResult {
    stage: u32,
    error: u32,
    pid: u32,
    ipc_read_fd: c_int,
    ipc_write_fd: c_int,
    inherited_handle_count: u32,
    process: *mut c_void,
    inherited_handles: [u64; MAX_EXTRA_HANDLES],
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct RawProcessMemory {
    pub private_bytes: usize,
    pub peak_private_bytes: usize,
    pub working_set_bytes: usize,
    pub peak_working_set_bytes: usize,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct RawUnixSecurityProbe {
    pub acg_policy_enabled: u8,
    pub acg_rwx_blocked: u8,
    pub in_job: u8,
    pub child_process_restricted: u8,
    pub strict_handle_checks: u8,
    pub extension_points_disabled: u8,
    pub is_app_container: u8,
    pub win32k_disabled: u8,
    pub acg_error_code: u32,
    pub integrity_rid: u32,
    pub enabled_group_count: u32,
    pub privilege_count: u32,
}

unsafe extern "C" {
    fn feather_sandbox_unix_spawn_ex(
        exe_path: *const c_char,
        argv: *const *const c_char,
        argc: usize,
        policy: *const RawUnixPolicy,
        options: *const RawUnixSpawnOptions,
        out: *mut RawUnixSpawnResult,
    ) -> c_int;
    fn feather_sandbox_unix_process_destroy(process: *mut c_void);
    fn feather_sandbox_unix_process_wait(
        process: *mut c_void,
        timeout_ms: u32,
        out_exit_code: *mut u32,
        out_error: *mut u32,
    ) -> c_int;
    fn feather_sandbox_unix_process_kill(process: *mut c_void, out_error: *mut u32) -> c_int;
    fn feather_sandbox_unix_process_memory(
        process: *mut c_void,
        out: *mut RawProcessMemory,
    ) -> c_int;
    fn feather_sandbox_unix_pid_is_alive(pid: u32) -> c_int;

    fn feather_sandbox_unix_probe_current(out: *mut RawUnixSecurityProbe);
    fn feather_sandbox_unix_try_virtual_alloc_rwx(out_error: *mut u32) -> c_int;
    fn feather_sandbox_unix_try_virtual_protect_rx(out_error: *mut u32) -> c_int;
    fn feather_sandbox_unix_try_spawn_child(
        exe_path: *const c_char,
        argv: *const *const c_char,
        argc: usize,
        out_error: *mut u32,
    ) -> c_int;
    fn feather_sandbox_unix_try_open_process(pid: u32, out_error: *mut u32) -> c_int;

    fn feather_sandbox_unix_pipe_pair(
        a_read: *mut c_int,
        a_write: *mut c_int,
        b_read: *mut c_int,
        b_write: *mut c_int,
        out_error: *mut u32,
    ) -> c_int;
    fn feather_sandbox_unix_validate_pipe_fd(fd: c_int, out_error: *mut u32) -> c_int;
    fn feather_sandbox_unix_pipe_read_exact(
        fd: c_int,
        buf: *mut u8,
        len: usize,
        out_error: *mut u32,
    ) -> c_int;
    fn feather_sandbox_unix_pipe_write_exact(
        fd: c_int,
        buf: *const u8,
        len: usize,
        out_error: *mut u32,
    ) -> c_int;
    fn feather_sandbox_unix_fd_close(fd: c_int);

    fn feather_sandbox_unix_shm_create(
        size: usize,
        out: *mut RawUnixShmMapping,
        out_error: *mut u32,
    ) -> c_int;
    fn feather_sandbox_unix_shm_open_inherited(
        fd: c_int,
        size: usize,
        read_only: u8,
        out: *mut RawUnixShmMapping,
        out_error: *mut u32,
    ) -> c_int;
    fn feather_sandbox_unix_shm_duplicate(
        source_fd: c_int,
        size: usize,
        read_only: u8,
        out: *mut RawUnixShmMapping,
        out_error: *mut u32,
    ) -> c_int;
    #[cfg(test)]
    fn feather_sandbox_unix_shm_duplicate_raw(
        source_fd: c_int,
        read_only: u8,
        out_fd: *mut c_int,
        out_error: *mut u32,
    ) -> c_int;
    fn feather_sandbox_unix_shm_close(view: *mut c_void, size: usize, fd: c_int);
    #[cfg(test)]
    fn feather_sandbox_unix_current_fd_count(out_count: *mut u32) -> c_int;
}

/// Owned native Unix child process handle; kills and reaps the child on drop.
pub(crate) struct NativeProcess(*mut c_void);

// SAFETY: `FeatherUnixProcess` only stores a POSIX `pid_t` and exit state;
// callers hold `&mut` or owned access so concurrent mutation/destroy cannot occur.
unsafe impl Send for NativeProcess {}

impl NativeProcess {
    pub(crate) fn wait(&self, timeout_ms: u32) -> (i32, u32, u32) {
        let mut exit_code = 0u32;
        let mut err = 0u32;
        // SAFETY: `self.0` is a live `FeatherUnixProcess` from `spawn_ex`;
        // out-pointers are valid stack addresses.
        let rc = unsafe {
            feather_sandbox_unix_process_wait(self.0, timeout_ms, &mut exit_code, &mut err)
        };
        (rc, exit_code, err)
    }

    pub(crate) fn kill(&self) -> Result<(), u32> {
        let mut err = 0u32;
        // SAFETY: `self.0` is a live `FeatherUnixProcess`; `err` is valid.
        let ok = unsafe { feather_sandbox_unix_process_kill(self.0, &mut err) };
        if ok == 0 { Err(err) } else { Ok(()) }
    }

    pub(crate) fn memory(&self) -> Option<RawProcessMemory> {
        let mut raw = RawProcessMemory::default();
        // SAFETY: `self.0` is a live `FeatherUnixProcess`; `raw` is valid.
        let ok = unsafe { feather_sandbox_unix_process_memory(self.0, &mut raw) };
        if ok == 0 { None } else { Some(raw) }
    }
}

impl Drop for NativeProcess {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` came from `feather_sandbox_unix_spawn_ex` and
            // is destroyed exactly once here.
            unsafe { feather_sandbox_unix_process_destroy(self.0) };
            self.0 = std::ptr::null_mut();
        }
    }
}

/// Owned POSIX pipe file descriptor, closed on drop.
pub(crate) struct PipeHandle(c_int);

impl PipeHandle {
    pub(crate) fn read_exact(&self, buf: &mut [u8]) -> (i32, u32) {
        let mut err = 0u32;
        // SAFETY: `self.0` is an open owned pipe fd; `buf` is valid for writes
        // of `buf.len()` bytes for the duration of the call.
        let status = unsafe {
            feather_sandbox_unix_pipe_read_exact(self.0, buf.as_mut_ptr(), buf.len(), &mut err)
        };
        (status, err)
    }

    pub(crate) fn write_all(&self, data: &[u8]) -> (i32, u32) {
        let mut err = 0u32;
        // SAFETY: `self.0` is an open owned pipe fd; `data` is valid for reads
        // of `data.len()` bytes for the duration of the call.
        let status = unsafe {
            feather_sandbox_unix_pipe_write_exact(self.0, data.as_ptr(), data.len(), &mut err)
        };
        (status, err)
    }

    pub(crate) fn adopt_inherited(value: usize) -> Result<Self, u32> {
        let Ok(fd) = c_int::try_from(value) else {
            return Err(9); // EBADF
        };
        let mut err = 0u32;
        // SAFETY: validator only calls `fstat` and `fcntl(F_SETFD, FD_CLOEXEC)`.
        let ok = unsafe { feather_sandbox_unix_validate_pipe_fd(fd, &mut err) };
        if ok == 0 { Err(err) } else { Ok(Self(fd)) }
    }
}

impl Drop for PipeHandle {
    fn drop(&mut self) {
        if self.0 >= 0 {
            // SAFETY: `self.0` is uniquely owned and closed exactly once.
            unsafe { feather_sandbox_unix_fd_close(self.0) };
            self.0 = -1;
        }
    }
}

/// Owned POSIX shared-memory file descriptor and verified `mmap` view.
pub(crate) struct NativeSharedMemory {
    fd: c_int,
    view: *mut u8,
    len: usize,
    read_only: bool,
}

// SAFETY: A POSIX `mmap` mapping and file descriptor are process-wide kernel
// resources with no thread affinity. Rust's `&self` / `&mut self` borrowing
// prevents concurrent aliasing within this process.
unsafe impl Send for NativeSharedMemory {}
unsafe impl Sync for NativeSharedMemory {}

impl NativeSharedMemory {
    pub(crate) fn create(size: usize) -> Result<Self, (i32, u32)> {
        let mut raw = RawUnixShmMapping {
            fd: -1,
            read_only: 0,
            reserved: [0; 3],
            view: std::ptr::null_mut(),
            size: 0,
        };
        let mut err = 0u32;
        // SAFETY: `raw` and `err` are valid stack out-pointers.
        let status = unsafe { feather_sandbox_unix_shm_create(size, &mut raw, &mut err) };
        if status != FEATHER_SHM_OK {
            return Err((status, err));
        }
        Ok(Self {
            fd: raw.fd,
            view: raw.view.cast::<u8>(),
            len: raw.size,
            read_only: raw.read_only != 0,
        })
    }

    pub(crate) fn open_inherited(
        raw_handle: u64,
        size: usize,
        read_only: bool,
    ) -> Result<Self, (i32, u32)> {
        let Ok(fd) = c_int::try_from(raw_handle) else {
            return Err((FEATHER_SHM_INVALID_HANDLE, 9));
        };
        let mut raw = RawUnixShmMapping {
            fd: -1,
            read_only: 0,
            reserved: [0; 3],
            view: std::ptr::null_mut(),
            size: 0,
        };
        let mut err = 0u32;
        // SAFETY: `feather_sandbox_unix_shm_open_inherited` validates `fd` with
        // `fstat` and maps it with `mmap`; it does not close `fd` on failure.
        let status = unsafe {
            feather_sandbox_unix_shm_open_inherited(
                fd,
                size,
                u8::from(read_only),
                &mut raw,
                &mut err,
            )
        };
        if status != FEATHER_SHM_OK {
            return Err((status, err));
        }
        Ok(Self {
            fd: raw.fd,
            view: raw.view.cast::<u8>(),
            len: raw.size,
            read_only: raw.read_only != 0,
        })
    }

    pub(crate) fn duplicate(&self, read_only: bool) -> Result<Self, (i32, u32)> {
        let mut raw = RawUnixShmMapping {
            fd: -1,
            read_only: 0,
            reserved: [0; 3],
            view: std::ptr::null_mut(),
            size: 0,
        };
        let mut err = 0u32;
        // SAFETY: `self.fd` is a live shared-memory fd owned by `self`.
        let status = unsafe {
            feather_sandbox_unix_shm_duplicate(
                self.fd,
                self.len,
                u8::from(read_only),
                &mut raw,
                &mut err,
            )
        };
        if status != FEATHER_SHM_OK {
            return Err((status, err));
        }
        Ok(Self {
            fd: raw.fd,
            view: raw.view.cast::<u8>(),
            len: raw.size,
            read_only: raw.read_only != 0,
        })
    }

    #[cfg(test)]
    pub(crate) fn duplicate_raw(&self, read_only: bool) -> Result<u64, (i32, u32)> {
        let mut out_fd: c_int = -1;
        let mut err = 0u32;
        // SAFETY: `self.fd` is live; out-pointers are valid stack locations.
        let status = unsafe {
            feather_sandbox_unix_shm_duplicate_raw(
                self.fd,
                u8::from(read_only),
                &mut out_fd,
                &mut err,
            )
        };
        if status != FEATHER_SHM_OK {
            return Err((status, err));
        }
        Ok(out_fd as u64)
    }

    pub(crate) fn raw_handle(&self) -> u64 {
        self.fd as u64
    }

    pub(crate) fn raw_fd(&self) -> c_int {
        self.fd
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    pub(crate) fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        // SAFETY: `self.view` was mapped via `mmap(..., PROT_READ, ...)` and
        // verified via `fstat` to cover at least `self.len` bytes for `self`'s lifetime.
        unsafe { std::slice::from_raw_parts(self.view, self.len) }
    }

    pub(crate) fn as_mut_slice(&mut self) -> Option<&mut [u8]> {
        if self.read_only {
            return None;
        }
        // SAFETY: `self.read_only` is false so `self.view` was mapped with
        // `PROT_READ | PROT_WRITE`; `&mut self` ensures exclusive access in this process.
        Some(unsafe { std::slice::from_raw_parts_mut(self.view, self.len) })
    }
}

impl Drop for NativeSharedMemory {
    fn drop(&mut self) {
        if !self.view.is_null() || self.fd >= 0 {
            // SAFETY: `self.view` and `self.fd` are uniquely owned and released once.
            unsafe {
                feather_sandbox_unix_shm_close(self.view.cast::<c_void>(), self.len, self.fd)
            };
            self.view = std::ptr::null_mut();
            self.fd = -1;
        }
    }
}

/// Safe descriptor for one extra shared-memory handle passed to `spawn_ex`.
pub(crate) struct SpawnExtraHandle<'a> {
    pub shm: &'a NativeSharedMemory,
    pub read_only: bool,
    pub handle_env: Option<&'a CStr>,
    pub size_env: Option<&'a CStr>,
}

/// Successful Unix spawn result.
pub(crate) struct Spawned {
    pub process: NativeProcess,
    pub pid: u32,
    pub ipc_read: PipeHandle,
    pub ipc_write: PipeHandle,
    pub app_container_sid: String,
    pub desktop: String,
    pub inherited_handles: Vec<u64>,
}

pub(crate) fn spawn_ex(
    exe: &CStr,
    args: &[CString],
    policy: &RawSandboxPolicy,
    extra_handles: &[SpawnExtraHandle<'_>],
    extra_env: &[(&CStr, &CStr)],
) -> Result<Spawned, (u32, u32)> {
    if extra_handles.len() > MAX_EXTRA_HANDLES || extra_env.len() > MAX_EXTRA_ENV {
        return Err((1, 22));
    }

    let argv_ptrs: Vec<*const c_char> = args.iter().map(|s| s.as_ptr()).collect();
    let raw_handles: Vec<RawUnixExtraHandle> = extra_handles
        .iter()
        .map(|item| RawUnixExtraHandle {
            source_fd: item.shm.raw_fd(),
            read_only: u8::from(item.read_only),
            reserved: [0; 3],
            byte_size: item.shm.len(),
            handle_env: item.handle_env.map_or(std::ptr::null(), CStr::as_ptr),
            size_env: item.size_env.map_or(std::ptr::null(), CStr::as_ptr),
        })
        .collect();
    let raw_env: Vec<RawUnixEnvPair> = extra_env
        .iter()
        .map(|(k, v)| RawUnixEnvPair {
            key: k.as_ptr(),
            value: v.as_ptr(),
        })
        .collect();

    let raw_options = RawUnixSpawnOptions {
        extra_handles: if raw_handles.is_empty() {
            std::ptr::null()
        } else {
            raw_handles.as_ptr()
        },
        extra_handle_count: raw_handles.len(),
        extra_env: if raw_env.is_empty() {
            std::ptr::null()
        } else {
            raw_env.as_ptr()
        },
        extra_env_count: raw_env.len(),
    };
    let options_ptr = if raw_handles.is_empty() && raw_env.is_empty() {
        std::ptr::null()
    } else {
        &raw_options as *const RawUnixSpawnOptions
    };

    let unix_policy = RawUnixPolicy::from(policy);
    let mut out = RawUnixSpawnResult {
        stage: 0,
        error: 0,
        pid: 0,
        ipc_read_fd: -1,
        ipc_write_fd: -1,
        inherited_handle_count: 0,
        process: std::ptr::null_mut(),
        inherited_handles: [0; MAX_EXTRA_HANDLES],
    };

    // SAFETY: `exe`, every `CString` in `args`, every env `CStr`, and every
    // `NativeSharedMemory` fd remain live for the duration of the synchronous call.
    let ok = unsafe {
        feather_sandbox_unix_spawn_ex(
            exe.as_ptr(),
            if argv_ptrs.is_empty() {
                std::ptr::null()
            } else {
                argv_ptrs.as_ptr()
            },
            argv_ptrs.len(),
            &unix_policy,
            options_ptr,
            &mut out,
        )
    };
    if ok == 0 {
        return Err((out.stage, out.error));
    }

    let count = (out.inherited_handle_count as usize).min(MAX_EXTRA_HANDLES);
    Ok(Spawned {
        process: NativeProcess(out.process),
        pid: out.pid,
        ipc_read: PipeHandle(out.ipc_read_fd),
        ipc_write: PipeHandle(out.ipc_write_fd),
        app_container_sid: String::new(),
        desktop: String::new(),
        inherited_handles: out.inherited_handles[..count].to_vec(),
    })
}

pub(crate) fn pipe_pair() -> Result<(PipeHandle, PipeHandle, PipeHandle, PipeHandle), u32> {
    let mut a_read: c_int = -1;
    let mut a_write: c_int = -1;
    let mut b_read: c_int = -1;
    let mut b_write: c_int = -1;
    let mut err = 0u32;
    // SAFETY: all out-pointers are valid stack locations.
    let ok = unsafe {
        feather_sandbox_unix_pipe_pair(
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

pub(crate) fn probe_current() -> RawUnixSecurityProbe {
    let mut raw = RawUnixSecurityProbe::default();
    // SAFETY: `raw` is a valid, initialized destination struct.
    unsafe { feather_sandbox_unix_probe_current(&mut raw) };
    raw
}

fn status_result(ok: c_int, err: u32) -> Result<(), u32> {
    if ok != 0 { Ok(()) } else { Err(err) }
}

pub(crate) fn try_virtual_alloc_rwx() -> Result<(), u32> {
    let mut err = 0u32;
    // SAFETY: `err` is a valid out-pointer.
    let ok = unsafe { feather_sandbox_unix_try_virtual_alloc_rwx(&mut err) };
    status_result(ok, err)
}

pub(crate) fn try_virtual_protect_rx() -> Result<(), u32> {
    let mut err = 0u32;
    // SAFETY: `err` is a valid out-pointer.
    let ok = unsafe { feather_sandbox_unix_try_virtual_protect_rx(&mut err) };
    status_result(ok, err)
}

pub(crate) fn try_spawn_child(exe: &CStr, args: &[CString]) -> Result<(), u32> {
    let argv_ptrs: Vec<*const c_char> = args.iter().map(|s| s.as_ptr()).collect();
    let mut err = 0u32;
    // SAFETY: `exe` and every element of `argv_ptrs` are NUL-terminated C strings.
    let ok = unsafe {
        feather_sandbox_unix_try_spawn_child(
            exe.as_ptr(),
            if argv_ptrs.is_empty() {
                std::ptr::null()
            } else {
                argv_ptrs.as_ptr()
            },
            argv_ptrs.len(),
            &mut err,
        )
    };
    status_result(ok, err)
}

pub(crate) fn try_open_process(pid: u32) -> Result<(), u32> {
    let mut err = 0u32;
    // SAFETY: plain integer PID and valid out-pointer.
    let ok = unsafe { feather_sandbox_unix_try_open_process(pid, &mut err) };
    status_result(ok, err)
}

pub(crate) fn pid_is_alive(pid: u32) -> bool {
    // SAFETY: pure POSIX PID query with no pointer arguments.
    unsafe { feather_sandbox_unix_pid_is_alive(pid) != 0 }
}

#[cfg(test)]
pub(crate) fn current_handle_count() -> Option<u32> {
    let mut count = 0u32;
    // SAFETY: `count` is a valid stack out-pointer.
    let ok = unsafe { feather_sandbox_unix_current_fd_count(&mut count) };
    if ok == 0 { None } else { Some(count) }
}

#[cfg(test)]
pub(crate) fn close_raw_handle(raw: u64) {
    if let Ok(fd) = c_int::try_from(raw) {
        // SAFETY: caller uniquely owns `raw` from `duplicate_raw`.
        unsafe { feather_sandbox_unix_fd_close(fd) };
    }
}
