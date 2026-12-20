//! Chromium-style Windows content-process sandbox for Feather.
//!
//! Because Feather's JavaScript engine (`feather-js`) is a pure-Rust bytecode
//! interpreter with no JIT compiler, content processes never require writable
//! and executable (`RWX`) memory. This crate enforces that invariant at the
//! Windows kernel level and isolates untrusted web content processes using:
//!
//! - **AppContainer** (`PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES`, zero
//!   capabilities, a fresh package SID per launch): a second, default-deny
//!   access check that keeps the child out of the user's files, other
//!   processes, and the network.
//! - **Low-Integrity Restricted Token** (`DISABLE_MAX_PRIVILEGE` +
//!   `SECURITY_MANDATORY_LOW_RID`): no privileges, and no write to anything at
//!   Medium integrity or above.
//! - **Private window station and desktop**: the child never shares USER
//!   objects, the clipboard or hooks with the user's desktop.
//! - **Win32k lockdown** (`WIN32K_SYSTEM_CALL_DISABLE_ALWAYS_ON`): no USER or
//!   GDI system calls at all.
//! - **Kernel Arbitrary Code Guard (ACG)** (`PROHIBIT_DYNAMIC_CODE_ALWAYS_ON`):
//!   blocks `VirtualAlloc(..., PAGE_EXECUTE_READWRITE)` and `VirtualProtect`
//!   promotions to executable memory with `ERROR_DYNAMIC_CODE_BLOCKED` (1655).
//! - **Child-Process Restriction** (`PROCESS_CREATION_CHILD_PROCESS_RESTRICTED`
//!   + Job `ActiveProcessLimit = 1`): blocks spawning child processes.
//! - **Image-load, font, CFG, CET, ASLR and heap mitigations.**
//! - **Windows Job Objects** (`KILL_ON_JOB_CLOSE`, `PROCESS_MEMORY` cap,
//!   `JOB_OBJECT_UILIMIT_ALL`, `DIE_ON_UNHANDLED_EXCEPTION`): enforces hard RAM
//!   caps and guarantees no content process can outlive the browser.
//! - **Explicit Handle-List Inheritance** (`PROC_THREAD_ATTRIBUTE_HANDLE_LIST`):
//!   exposes strictly the two anonymous IPC pipe handles plus any explicitly
//!   brokered [`SharedMemory`] handles (duplicated with least-privilege access).
//!
//! All `unsafe` code lives in the private `ffi` module.

#![deny(unsafe_code)]

#[cfg(windows)]
mod ffi;
#[cfg(unix)]
#[path = "unix.rs"]
mod ffi;
pub mod ipc;
pub mod policy;
pub mod shm;

#[cfg(unix)]
use std::ffi::CString;
use std::ffi::OsStr;
use std::fmt;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::time::Duration;

pub use ipc::{
    ENV_IPC_READ_HANDLE, ENV_IPC_WRITE_HANDLE, IpcChannel, IpcError, MAX_IPC_MESSAGE_BYTES,
};
pub use policy::{AppContainer, DEFAULT_CONTENT_MEMORY_LIMIT, SandboxPolicy};
pub use shm::{
    ENV_SHM_HANDLE, ENV_SHM_SIZE, FRAME_HEADER_BYTES, FRAME_HEADER_MAGIC, FRAME_HEADER_VERSION,
    FRAME_READY_NOTICE_BYTES, FrameHeader, FrameReadyNotice, MAX_FRAME_DIMENSION, MAX_SHM_BYTES,
    SharedFrameSlot, SharedMemory, ShmError,
};

/// OS error code returned when dynamic RWX/RX code creation is blocked
/// (`ERROR_DYNAMIC_CODE_BLOCKED` = 1655 on Windows, `EPERM` = 1 on Unix).
#[cfg(windows)]
pub const ERROR_DYNAMIC_CODE_BLOCKED: u32 = 1655;
#[cfg(unix)]
pub const ERROR_DYNAMIC_CODE_BLOCKED: u32 = 1;

/// OS error code returned when child process creation is blocked
/// (`ERROR_CHILD_PROCESS_BLOCKED` = 367 on Windows, `EPERM` = 1 on Unix).
#[cfg(windows)]
pub const ERROR_CHILD_PROCESS_BLOCKED: u32 = 367;
#[cfg(unix)]
pub const ERROR_CHILD_PROCESS_BLOCKED: u32 = 1;

/// OS error code for access denied (`ERROR_ACCESS_DENIED` = 5 on Windows,
/// `EACCES` = 13 on Unix).
#[cfg(windows)]
pub const ERROR_ACCESS_DENIED: u32 = 5;
#[cfg(unix)]
pub const ERROR_ACCESS_DENIED: u32 = 13;

/// Winsock `WSAEACCES`: the socket operation was refused by policy.
pub const WSAEACCES: u32 = 10013;

/// Integrity RID for Untrusted integrity (`S-1-16-0`).
pub const SECURITY_MANDATORY_UNTRUSTED_RID: u32 = 0x0000;

/// Integrity RID for Low integrity (`S-1-16-4096`).
pub const SECURITY_MANDATORY_LOW_RID: u32 = 0x1000;

/// Integrity RID for Medium integrity (`S-1-16-8192`).
pub const SECURITY_MANDATORY_MEDIUM_RID: u32 = 0x2000;

/// Integrity RID for High integrity (`S-1-16-12288`).
pub const SECURITY_MANDATORY_HIGH_RID: u32 = 0x3000;

/// Integrity RID for System integrity (`S-1-16-16384`).
pub const SECURITY_MANDATORY_SYSTEM_RID: u32 = 0x4000;

/// `PROCESS_TERMINATE` access right.
pub const PROCESS_TERMINATE: u32 = 0x0001;
/// `PROCESS_VM_WRITE` access right.
pub const PROCESS_VM_WRITE: u32 = 0x0020;
/// `PROCESS_VM_READ` access right.
pub const PROCESS_VM_READ: u32 = 0x0010;
/// `PROCESS_DUP_HANDLE` access right.
pub const PROCESS_DUP_HANDLE: u32 = 0x0040;
/// `PROCESS_QUERY_INFORMATION` access right.
pub const PROCESS_QUERY_INFORMATION: u32 = 0x0400;
/// `PROCESS_QUERY_LIMITED_INFORMATION` access right.
pub const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

/// SID of `ALL APPLICATION PACKAGES`.
pub const ALL_APPLICATION_PACKAGES_SID: &str = "S-1-15-2-1";
/// SID of `ALL RESTRICTED APPLICATION PACKAGES`.
pub const ALL_RESTRICTED_APPLICATION_PACKAGES_SID: &str = "S-1-15-2-2";

const FEATHER_SANDBOX_INVALID_ARG: u32 = 1;
const FEATHER_SANDBOX_PIPE: u32 = 2;
const FEATHER_SANDBOX_TOKEN: u32 = 3;
const FEATHER_SANDBOX_JOB: u32 = 4;
const FEATHER_SANDBOX_ATTRIBUTES: u32 = 5;
const FEATHER_SANDBOX_SPAWN: u32 = 6;
const FEATHER_SANDBOX_ASSIGN_JOB: u32 = 7;
const FEATHER_SANDBOX_RESUME: u32 = 8;
const FEATHER_SANDBOX_APP_CONTAINER: u32 = 12;
const FEATHER_SANDBOX_DESKTOP: u32 = 13;
const FEATHER_SANDBOX_SHM: u32 = 14;

/// Errors returned when spawning or managing a [`SandboxedProcess`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Invalid executable path, argument, or policy configuration.
    InvalidArgument(&'static str),
    /// Creating or configuring the IPC anonymous pipes failed.
    Pipe { code: u32 },
    /// Creating or lowering the restricted token failed.
    Token { code: u32 },
    /// Creating or configuring the Windows Job Object failed.
    Job { code: u32 },
    /// Initializing the `PROC_THREAD_ATTRIBUTE_LIST` failed.
    Attributes { code: u32 },
    /// `CreateProcessAsUserW` / `CreateProcessW` failed.
    Spawn { code: u32 },
    /// Assigning the suspended child process to its Job Object failed.
    AssignJob { code: u32 },
    /// Resuming the child process's primary thread failed.
    Resume { code: u32 },
    /// Deriving the AppContainer SID failed (`code` may be an HRESULT).
    AppContainer { code: u32 },
    /// Creating the private window station or desktop failed.
    Desktop { code: u32 },
    /// Duplicating a brokered [`SharedMemory`] handle for inheritance failed.
    SharedMemory { code: u32 },
    /// Waiting on or querying the child process's exit code failed.
    Wait { code: u32 },
    /// Terminating the child process / Job Object failed.
    Kill { code: u32 },
    /// Native allocation or unexpected internal error.
    Memory { code: u32 },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidArgument(msg) => write!(f, "invalid sandbox argument: {msg}"),
            Error::Pipe { code } => write!(f, "IPC pipe setup failed (Windows error {code})"),
            Error::Token { code } => {
                write!(f, "restricted token setup failed (Windows error {code})")
            }
            Error::Job { code } => write!(f, "Job Object setup failed (Windows error {code})"),
            Error::Attributes { code } => {
                write!(
                    f,
                    "process attribute list setup failed (Windows error {code})"
                )
            }
            Error::Spawn { code } => {
                write!(
                    f,
                    "sandboxed process creation failed (Windows error {code})"
                )
            }
            Error::AssignJob { code } => {
                write!(f, "Job Object assignment failed (Windows error {code})")
            }
            Error::Resume { code } => {
                write!(
                    f,
                    "resuming sandboxed process failed (Windows error {code})"
                )
            }
            Error::AppContainer { code } => {
                write!(f, "AppContainer setup failed (error {code:#010x})")
            }
            Error::Desktop { code } => {
                write!(f, "private desktop setup failed (Windows error {code})")
            }
            Error::SharedMemory { code } => {
                write!(
                    f,
                    "shared-memory handle duplication failed (Windows error {code})"
                )
            }
            Error::Wait { code } => {
                write!(
                    f,
                    "waiting for sandboxed process failed (Windows error {code})"
                )
            }
            Error::Kill { code } => {
                write!(
                    f,
                    "terminating sandboxed process failed (Windows error {code})"
                )
            }
            Error::Memory { code } => {
                write!(f, "sandbox memory error (Windows error {code})")
            }
        }
    }
}

impl std::error::Error for Error {}

/// Memory usage snapshot for a [`SandboxedProcess`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessMemory {
    /// Current private commit charge in bytes (`PrivateUsage` / `PagefileUsage`).
    pub private_bytes: usize,
    /// Peak private commit charge in bytes (combining process & Job Object counters).
    pub peak_private_bytes: usize,
    /// Current resident working set size in bytes.
    pub working_set_bytes: usize,
    /// Peak working set size in bytes.
    pub peak_working_set_bytes: usize,
}

/// Active security mitigations and token state reported by
/// [`probe_current_process`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessSecurityProbe {
    /// `true` iff `ProcessDynamicCodePolicy` reports `ProhibitDynamicCode` AND
    /// a live `VirtualAlloc(..., PAGE_EXECUTE_READWRITE)` call was blocked by
    /// the kernel with `ERROR_DYNAMIC_CODE_BLOCKED` (1655).
    pub acg_enforced: bool,
    /// `true` if `GetProcessMitigationPolicy(ProcessDynamicCodePolicy)` reports
    /// `ProhibitDynamicCode` enabled.
    pub acg_policy_enabled: bool,
    /// Exact Windows error code returned by `VirtualAlloc(PAGE_EXECUTE_READWRITE)`
    /// (`1655` = `ERROR_DYNAMIC_CODE_BLOCKED` when ACG is enforced, `0` if RWX succeeded).
    pub acg_error_code: u32,
    /// Current process token integrity level RID (e.g. `0x1000` = Low, `0x2000` = Medium).
    pub integrity_rid: u32,
    /// `true` if `IsProcessInJob` reports this process is inside a Job Object.
    pub in_job: bool,
    /// `true` if `ProcessChildProcessPolicy` reports `NoChildProcessCreation`.
    pub child_process_restricted: bool,
    /// `true` if `ProcessStrictHandleCheckPolicy` is active.
    pub strict_handle_checks: bool,
    /// `true` if `ProcessExtensionPointDisablePolicy` is active.
    pub extension_points_disabled: bool,
    /// `true` if `ProcessSignaturePolicy` enforces Microsoft-signed-only DLLs.
    pub microsoft_signed_only: bool,
    /// `true` if the token is an AppContainer (lowbox) token.
    pub is_app_container: bool,
    /// The AppContainer package SID (`S-1-15-2-...`), empty outside one.
    pub app_container_sid: String,
    /// `true` if `ProcessSystemCallDisablePolicy` disallows win32k calls.
    pub win32k_disabled: bool,
    /// `ProcessImageLoadPolicy.NoRemoteImages`.
    pub image_load_no_remote: bool,
    /// `ProcessImageLoadPolicy.NoLowMandatoryLabelImages`.
    pub image_load_no_low_label: bool,
    /// `ProcessImageLoadPolicy.PreferSystem32Images`.
    pub image_load_prefer_system32: bool,
    /// `ProcessFontDisablePolicy.DisableNonSystemFonts`.
    pub non_system_fonts_disabled: bool,
    /// `ProcessControlFlowGuardPolicy.EnableControlFlowGuard`.
    pub control_flow_guard: bool,
    /// `ProcessUserShadowStackPolicy.EnableUserShadowStack`.
    pub cet_shadow_stacks: bool,
    /// `ProcessASLRPolicy.EnableBottomUpRandomization`.
    pub bottom_up_aslr: bool,
    /// `ProcessASLRPolicy.EnableHighEntropy`.
    pub high_entropy_aslr: bool,
    /// `ProcessASLRPolicy.EnableForceRelocateImages`.
    pub force_relocate_images: bool,
    /// Groups in the token that are enabled for access checks.
    pub enabled_group_count: u32,
    /// Privileges the token still holds (enabled or not).
    pub privilege_count: u32,
    /// `STARTUPINFO.lpDesktop` of this process (`winsta\desktop`), empty if
    /// it inherited its parent's.
    pub desktop: String,
}

impl ProcessSecurityProbe {
    /// Returns `true` if the process runs at Low integrity (`S-1-16-4096`) or lower.
    pub const fn is_low_integrity(&self) -> bool {
        self.integrity_rid <= SECURITY_MANDATORY_LOW_RID
    }
}

/// Outcome of a probe that needs `user32.dll` at run time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserCall {
    /// The call succeeded (the object opened, the window was found).
    Succeeded,
    /// user32 loaded but the call failed with this Win32 error.
    Failed(u32),
    /// user32 could not be loaded or initialised (as under Win32 lockdown).
    User32Unavailable(u32),
}

/// Access rights granted to a sandboxed child process on an inherited
/// [`SharedMemory`] handle (kernel-enforced via `DuplicateHandle`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShmAccess {
    /// Child may only map read-only views (`FILE_MAP_READ`). Attempting a
    /// writable mapping fails in the kernel with `ERROR_ACCESS_DENIED` (5).
    ReadOnly,
    /// Child may map read-write views (`FILE_MAP_READ | FILE_MAP_WRITE`).
    /// Execution and security-descriptor modification rights are never granted.
    ReadWrite,
}

#[derive(Debug, Clone)]
struct InheritedShmSpec<'a> {
    shm: &'a SharedMemory,
    access: ShmAccess,
    handle_env: Option<String>,
    size_env: Option<String>,
}

/// Optional launch attachments for [`SandboxedProcess::spawn_with_options`]:
/// brokered [`SharedMemory`] handles placed into
/// `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` and extra child environment variables.
///
/// The child still inherits strictly the two IPC pipe handles plus the exact
/// [`SharedMemory`] handles added here — zero unintended handles.
#[derive(Debug, Clone, Default)]
pub struct SpawnOptions<'a> {
    shared_memories: Vec<InheritedShmSpec<'a>>,
    env_vars: Vec<(String, String)>,
}

impl<'a> SpawnOptions<'a> {
    /// Creates an empty set of spawn options (equivalent to
    /// [`SandboxedProcess::spawn`]).
    pub fn new() -> Self {
        Self::default()
    }

    /// Passes `shm` into `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` with `access`
    /// rights and exposes its child handle value and byte size via
    /// [`ENV_SHM_HANDLE`] (`FEATHER_SHM_HANDLE`) and [`ENV_SHM_SIZE`]
    /// (`FEATHER_SHM_SIZE`).
    pub fn with_shared_memory(mut self, shm: &'a SharedMemory, access: ShmAccess) -> Self {
        self.shared_memories.push(InheritedShmSpec {
            shm,
            access,
            handle_env: Some(ENV_SHM_HANDLE.to_string()),
            size_env: Some(ENV_SHM_SIZE.to_string()),
        });
        self
    }

    /// Convenience helper passing a [`SharedFrameSlot`]'s backing
    /// [`SharedMemory`] via [`ENV_SHM_HANDLE`] and [`ENV_SHM_SIZE`].
    pub fn with_frame_slot(self, slot: &'a SharedFrameSlot, access: ShmAccess) -> Self {
        self.with_shared_memory(slot.shared_memory(), access)
    }

    /// Passes `shm` into `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` with `access`
    /// rights, exposing its child handle numeric value in `handle_env` and
    /// (when `Some`) its byte length in `size_env`.
    pub fn with_named_shared_memory(
        mut self,
        shm: &'a SharedMemory,
        access: ShmAccess,
        handle_env: impl Into<String>,
        size_env: Option<String>,
    ) -> Self {
        self.shared_memories.push(InheritedShmSpec {
            shm,
            access,
            handle_env: Some(handle_env.into()),
            size_env,
        });
        self
    }

    /// Passes `shm` into `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` with `access`
    /// rights without injecting environment variables. Retrieve the child-side
    /// handle numeric value from [`SandboxedProcess::inherited_shm_handles`]
    /// to forward it over [`IpcChannel`].
    pub fn with_shared_memory_handle(mut self, shm: &'a SharedMemory, access: ShmAccess) -> Self {
        self.shared_memories.push(InheritedShmSpec {
            shm,
            access,
            handle_env: None,
            size_env: None,
        });
        self
    }

    /// Injects a `key=value` environment variable into the child process's
    /// environment block.
    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env_vars.push((key.into(), value.into()));
        self
    }
}

/// Handle to a running sandboxed Windows child process and its IPC channel.
///
/// Dropping [`SandboxedProcess`] closes the underlying Windows Job Object,
/// triggering kernel `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` so the child process
/// is guaranteed to terminate immediately with zero orphans left behind. Its
/// private window station and desktop are closed with it.
pub struct SandboxedProcess {
    // Field order matters for drop: the IPC pipes close before the process
    // box kills the job.
    ipc: IpcChannel,
    process: ffi::NativeProcess,
    pid: u32,
    app_container_sid: Option<String>,
    desktop: Option<String>,
    inherited_shm_handles: Vec<u64>,
}

impl SandboxedProcess {
    /// Launches `exe` with command-line `args` inside a fresh Windows sandbox
    /// governed by `policy`.
    pub fn spawn<P: AsRef<Path>>(
        exe: P,
        args: &[&str],
        policy: &SandboxPolicy,
    ) -> Result<Self, Error> {
        Self::spawn_with_options(exe, args, policy, &SpawnOptions::new())
    }

    /// Launches `exe` with command-line `args` inside a fresh Windows sandbox
    /// governed by `policy`, additionally passing any brokered
    /// [`SharedMemory`] handles and extra environment pairs configured in
    /// `options`.
    pub fn spawn_with_options<P: AsRef<Path>>(
        exe: P,
        args: &[&str],
        policy: &SandboxPolicy,
        options: &SpawnOptions<'_>,
    ) -> Result<Self, Error> {
        let exe_os = exe.as_ref().as_os_str();
        if exe_os.is_empty() {
            return Err(Error::InvalidArgument("executable path is empty"));
        }
        if policy.job_memory_limit_bytes == Some(0) {
            return Err(Error::InvalidArgument(
                "job_memory_limit_bytes cannot be zero",
            ));
        }
        if policy.less_privileged_app_container
            && !matches!(policy.app_container, AppContainer::Named(_))
        {
            return Err(Error::InvalidArgument(
                "less_privileged_app_container requires AppContainer::Named",
            ));
        }
        if options.shared_memories.len() > ffi::MAX_EXTRA_HANDLES {
            return Err(Error::InvalidArgument(
                "too many shared-memory handles (max 32)",
            ));
        }
        if options.env_vars.len() > ffi::MAX_EXTRA_ENV {
            return Err(Error::InvalidArgument(
                "too many extra environment variables (max 64)",
            ));
        }

        if let AppContainer::Named(name) = policy.app_container
            && (name.is_empty() || name.chars().count() > 64)
        {
            return Err(Error::InvalidArgument(
                "AppContainer name must be 1 to 64 characters",
            ));
        }

        let mut seen_env_keys: Vec<String> = Vec::new();
        for spec in &options.shared_memories {
            if matches!(spec.access, ShmAccess::ReadWrite) && spec.shm.is_read_only() {
                return Err(Error::InvalidArgument(
                    "cannot share a read-only SharedMemory as ReadWrite",
                ));
            }
            if let Some(key) = &spec.handle_env {
                validate_extra_env_key(key, &mut seen_env_keys)?;
            }
            if let Some(key) = &spec.size_env {
                validate_extra_env_key(key, &mut seen_env_keys)?;
            }
        }
        for (key, _) in &options.env_vars {
            validate_extra_env_key(key, &mut seen_env_keys)?;
        }

        #[cfg(windows)]
        let spawned = {
            struct EncodedShmEnv {
                handle_env: Option<Vec<u16>>,
                size_env: Option<Vec<u16>>,
            }

            let mut encoded_shm_envs: Vec<EncodedShmEnv> =
                Vec::with_capacity(options.shared_memories.len());
            for spec in &options.shared_memories {
                let handle_env = match &spec.handle_env {
                    Some(key) => Some(encode_wide_os(OsStr::new(key))?),
                    None => None,
                };
                let size_env = match &spec.size_env {
                    Some(key) => Some(encode_wide_os(OsStr::new(key))?),
                    None => None,
                };
                encoded_shm_envs.push(EncodedShmEnv {
                    handle_env,
                    size_env,
                });
            }

            let mut encoded_extra_env: Vec<(Vec<u16>, Vec<u16>)> =
                Vec::with_capacity(options.env_vars.len());
            for (key, value) in &options.env_vars {
                encoded_extra_env.push((
                    encode_wide_os(OsStr::new(key))?,
                    encode_wide_os(OsStr::new(value))?,
                ));
            }

            let exe_wide = encode_wide_os(exe_os)?;
            let cmd_wide = build_command_line(exe_os, args)?;
            let name_wide = match policy.app_container {
                AppContainer::Named(name) => Some(encode_wide_os(OsStr::new(name))?),
                _ => None,
            };
            let mut raw_policy = policy.to_raw();
            if let Some(name) = &name_wide {
                raw_policy.app_container_name = name.as_ptr();
            }

            let extra_handles: Vec<ffi::SpawnExtraHandle<'_>> = options
                .shared_memories
                .iter()
                .zip(encoded_shm_envs.iter())
                .map(|(spec, env)| ffi::SpawnExtraHandle {
                    shm: spec.shm.native(),
                    read_only: matches!(spec.access, ShmAccess::ReadOnly),
                    handle_env: env.handle_env.as_deref(),
                    size_env: env.size_env.as_deref(),
                })
                .collect();
            let extra_env_slices: Vec<(&[u16], &[u16])> = encoded_extra_env
                .iter()
                .map(|(k, v)| (k.as_slice(), v.as_slice()))
                .collect();

            let result = ffi::spawn_ex(
                &exe_wide,
                &cmd_wide,
                &raw_policy,
                &extra_handles,
                &extra_env_slices,
            );
            // `name_wide` had to outlive the native call above.
            drop(name_wide);
            result
        };

        #[cfg(unix)]
        let spawned = {
            struct EncodedShmEnv {
                handle_env: Option<CString>,
                size_env: Option<CString>,
            }

            let mut encoded_shm_envs: Vec<EncodedShmEnv> =
                Vec::with_capacity(options.shared_memories.len());
            for spec in &options.shared_memories {
                let handle_env = match &spec.handle_env {
                    Some(key) => Some(encode_cstr_os(OsStr::new(key))?),
                    None => None,
                };
                let size_env = match &spec.size_env {
                    Some(key) => Some(encode_cstr_os(OsStr::new(key))?),
                    None => None,
                };
                encoded_shm_envs.push(EncodedShmEnv {
                    handle_env,
                    size_env,
                });
            }

            let mut encoded_extra_env: Vec<(CString, CString)> =
                Vec::with_capacity(options.env_vars.len());
            for (key, value) in &options.env_vars {
                encoded_extra_env.push((
                    encode_cstr_os(OsStr::new(key))?,
                    encode_cstr_os(OsStr::new(value))?,
                ));
            }

            let exe_c = encode_cstr_os(exe_os)?;
            let mut args_c = Vec::with_capacity(args.len());
            for arg in args {
                args_c.push(encode_cstr_os(OsStr::new(arg))?);
            }
            let raw_policy = policy.to_raw();

            let extra_handles: Vec<ffi::SpawnExtraHandle<'_>> = options
                .shared_memories
                .iter()
                .zip(encoded_shm_envs.iter())
                .map(|(spec, env)| ffi::SpawnExtraHandle {
                    shm: spec.shm.native(),
                    read_only: matches!(spec.access, ShmAccess::ReadOnly),
                    handle_env: env.handle_env.as_deref(),
                    size_env: env.size_env.as_deref(),
                })
                .collect();
            let extra_env_slices: Vec<(&std::ffi::CStr, &std::ffi::CStr)> = encoded_extra_env
                .iter()
                .map(|(k, v)| (k.as_c_str(), v.as_c_str()))
                .collect();

            ffi::spawn_ex(
                &exe_c,
                &args_c,
                &raw_policy,
                &extra_handles,
                &extra_env_slices,
            )
        };

        let spawned = spawned.map_err(|(stage, code)| match stage {
            FEATHER_SANDBOX_INVALID_ARG => {
                Error::InvalidArgument("native layer rejected parameters")
            }
            FEATHER_SANDBOX_PIPE => Error::Pipe { code },
            FEATHER_SANDBOX_TOKEN => Error::Token { code },
            FEATHER_SANDBOX_JOB => Error::Job { code },
            FEATHER_SANDBOX_ATTRIBUTES => Error::Attributes { code },
            FEATHER_SANDBOX_SPAWN => Error::Spawn { code },
            FEATHER_SANDBOX_ASSIGN_JOB => Error::AssignJob { code },
            FEATHER_SANDBOX_RESUME => Error::Resume { code },
            FEATHER_SANDBOX_APP_CONTAINER => Error::AppContainer { code },
            FEATHER_SANDBOX_DESKTOP => Error::Desktop { code },
            FEATHER_SANDBOX_SHM => Error::SharedMemory { code },
            _ => Error::Memory { code },
        })?;

        let non_empty = |s: String| if s.is_empty() { None } else { Some(s) };
        Ok(Self {
            ipc: IpcChannel::from_pipes(spawned.ipc_read, spawned.ipc_write),
            process: spawned.process,
            pid: spawned.pid,
            app_container_sid: non_empty(spawned.app_container_sid),
            desktop: non_empty(spawned.desktop),
            inherited_shm_handles: spawned.inherited_handles,
        })
    }

    /// Returns the OS process identifier of the sandboxed child.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// The child's AppContainer package SID (`S-1-15-2-...`), if it has one.
    /// A broker grants the child access to a specific object by adding this
    /// SID to that object's DACL (see [`grant_read`]).
    pub fn app_container_sid(&self) -> Option<&str> {
        self.app_container_sid.as_deref()
    }

    /// The child's private `winsta\desktop`, if it has one.
    pub fn desktop(&self) -> Option<&str> {
        self.desktop.as_deref()
    }

    /// Child-side numeric handle values of every [`SharedMemory`] attached via
    /// [`SpawnOptions`], in the exact order they were added.
    pub fn inherited_shm_handles(&self) -> &[u64] {
        &self.inherited_shm_handles
    }

    /// Returns mutable access to the bidirectional framed IPC channel.
    pub fn ipc(&mut self) -> &mut IpcChannel {
        &mut self.ipc
    }

    /// Queries current and peak memory counters from the process and its Job Object.
    pub fn memory_usage(&self) -> Option<ProcessMemory> {
        let raw = self.process.memory()?;
        Some(ProcessMemory {
            private_bytes: raw.private_bytes,
            peak_private_bytes: raw.peak_private_bytes,
            working_set_bytes: raw.working_set_bytes,
            peak_working_set_bytes: raw.peak_working_set_bytes,
        })
    }

    /// Non-blocking check for whether the child has exited, returning its exit
    /// code if terminated or `None` if still running.
    pub fn try_wait(&mut self) -> Result<Option<u32>, Error> {
        self.wait_timeout(Duration::ZERO)
    }

    /// Waits up to `timeout` for the child process to exit. Returns
    /// `Ok(Some(exit_code))` if exited, or `Ok(None)` if still running when
    /// `timeout` elapses.
    pub fn wait_timeout(&mut self, timeout: Duration) -> Result<Option<u32>, Error> {
        // Never pass `INFINITE` (`u32::MAX`) accidentally.
        let timeout_ms = timeout.as_millis().min((u32::MAX - 1) as u128) as u32;
        match self.process.wait(timeout_ms) {
            (1, exit_code, _) => Ok(Some(exit_code)),
            (0, _, _) => Ok(None),
            (_, _, code) => Err(Error::Wait { code }),
        }
    }

    /// Immediately terminates the child's Job Object and waits for exit.
    pub fn kill(&mut self) -> Result<(), Error> {
        self.process.kill().map_err(|code| Error::Kill { code })
    }
}

/// Inspects the calling process's active security mitigations,
/// token/sandbox state, desktop, and Job/parent-death membership, including a
/// live RWX memory probe.
#[cfg(windows)]
pub fn probe_current_process() -> ProcessSecurityProbe {
    let raw = ffi::probe_current();
    let acg_policy_enabled = raw.acg_policy_enabled != 0;
    let acg_rwx_blocked = raw.acg_rwx_blocked != 0;
    ProcessSecurityProbe {
        acg_enforced: acg_policy_enabled && acg_rwx_blocked,
        acg_policy_enabled,
        acg_error_code: raw.acg_error_code,
        integrity_rid: raw.integrity_rid,
        in_job: raw.in_job != 0,
        child_process_restricted: raw.child_process_restricted != 0,
        strict_handle_checks: raw.strict_handle_checks != 0,
        extension_points_disabled: raw.extension_points_disabled != 0,
        microsoft_signed_only: raw.microsoft_signed_only != 0,
        is_app_container: raw.is_app_container != 0,
        app_container_sid: ffi::text_from_buf(&raw.app_container_sid),
        win32k_disabled: raw.win32k_disabled != 0,
        image_load_no_remote: raw.image_load_no_remote != 0,
        image_load_no_low_label: raw.image_load_no_low_label != 0,
        image_load_prefer_system32: raw.image_load_prefer_system32 != 0,
        non_system_fonts_disabled: raw.non_system_fonts_disabled != 0,
        control_flow_guard: raw.control_flow_guard != 0,
        cet_shadow_stacks: raw.cet_shadow_stacks != 0,
        bottom_up_aslr: raw.bottom_up_aslr != 0,
        high_entropy_aslr: raw.high_entropy_aslr != 0,
        force_relocate_images: raw.force_relocate_images != 0,
        enabled_group_count: raw.enabled_group_count,
        privilege_count: raw.privilege_count,
        desktop: ffi::text_from_buf(&raw.desktop),
    }
}

/// Inspects the calling process's active Unix sandbox posture (seccomp-bpf /
/// Seatbelt, `PR_SET_NO_NEW_PRIVS`, `PR_SET_PDEATHSIG`, and a live RWX `mmap`
/// probe).
#[cfg(unix)]
pub fn probe_current_process() -> ProcessSecurityProbe {
    let raw = ffi::probe_current();
    let acg_policy_enabled = raw.acg_policy_enabled != 0;
    let acg_rwx_blocked = raw.acg_rwx_blocked != 0;
    ProcessSecurityProbe {
        acg_enforced: acg_policy_enabled && acg_rwx_blocked,
        acg_policy_enabled,
        acg_error_code: raw.acg_error_code,
        integrity_rid: raw.integrity_rid,
        in_job: raw.in_job != 0,
        child_process_restricted: raw.child_process_restricted != 0,
        strict_handle_checks: raw.strict_handle_checks != 0,
        extension_points_disabled: raw.extension_points_disabled != 0,
        microsoft_signed_only: false,
        is_app_container: raw.is_app_container != 0,
        app_container_sid: String::new(),
        win32k_disabled: raw.win32k_disabled != 0,
        image_load_no_remote: false,
        image_load_no_low_label: false,
        image_load_prefer_system32: false,
        non_system_fonts_disabled: false,
        control_flow_guard: false,
        cet_shadow_stacks: false,
        bottom_up_aslr: false,
        high_entropy_aslr: false,
        force_relocate_images: false,
        enabled_group_count: raw.enabled_group_count,
        privilege_count: raw.privilege_count,
        desktop: String::new(),
    }
}

/// Attempts `VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE)`.
///
/// Returns `Ok(())` if the allocation succeeded (and immediately frees the page),
/// or `Err(win32_error)` if blocked by the kernel (expected:
/// [`ERROR_DYNAMIC_CODE_BLOCKED`] = `1655` under ACG).
pub fn attempt_virtual_alloc_rwx() -> Result<(), u32> {
    ffi::try_virtual_alloc_rwx()
}

/// Allocates a `PAGE_READWRITE` page and attempts to change its protection to
/// `PAGE_EXECUTE_READ` via `VirtualProtect`.
///
/// Returns `Ok(())` if promotion succeeded, or `Err(win32_error)` if blocked by
/// the kernel (expected: [`ERROR_DYNAMIC_CODE_BLOCKED`] = `1655` under ACG).
pub fn attempt_virtual_protect_rx() -> Result<(), u32> {
    ffi::try_virtual_protect_rx()
}

/// Attempts to spawn a child process (`exe`) via the native OS API.
///
/// If creation unexpectedly succeeds, the child is immediately terminated before
/// returning `Ok(())`. If blocked by kernel policy, returns `Err(os_error)`.
pub fn attempt_spawn_child<P: AsRef<Path>>(exe: P, args: &[&str]) -> Result<(), u32> {
    #[cfg(windows)]
    {
        let exe_os = exe.as_ref().as_os_str();
        let Ok(exe_wide) = encode_wide_os(exe_os) else {
            return Err(87); // ERROR_INVALID_PARAMETER
        };
        let Ok(cmd_wide) = build_command_line(exe_os, args) else {
            return Err(87);
        };
        ffi::try_spawn_child(&exe_wide, &cmd_wide)
    }
    #[cfg(unix)]
    {
        let Ok(exe_c) = encode_cstr_os(exe.as_ref().as_os_str()) else {
            return Err(22); // EINVAL
        };
        let mut args_c = Vec::with_capacity(args.len());
        for arg in args {
            let Ok(c) = encode_cstr_os(OsStr::new(arg)) else {
                return Err(22);
            };
            args_c.push(c);
        }
        ffi::try_spawn_child(&exe_c, &args_c)
    }
}

/// Attempts to inspect/open another process (`OpenProcess` on Windows,
/// `process_vm_readv` / `kill(pid, 0)` on Unix).
pub fn attempt_open_process(pid: u32, access: u32) -> Result<(), u32> {
    #[cfg(windows)]
    {
        ffi::try_open_process(pid, access)
    }
    #[cfg(unix)]
    {
        let _ = access;
        ffi::try_open_process(pid)
    }
}

/// Loads user32 at run time and attempts `OpenWindowStationW(name)` (for
/// example `"WinSta0"`, the user's interactive window station).
pub fn attempt_open_window_station(name: &str) -> UserCall {
    #[cfg(windows)]
    {
        let Ok(wide) = encode_wide_os(OsStr::new(name)) else {
            return UserCall::Failed(87);
        };
        user_call(ffi::try_open_window_station(&wide))
    }
    #[cfg(unix)]
    {
        let _ = name;
        UserCall::User32Unavailable(38) // ENOSYS
    }
}

/// Loads user32 at run time and calls `FindWindowW(class_name, NULL)`, which
/// only sees top-level windows on the caller's own desktop.
pub fn attempt_find_window(class_name: &str) -> UserCall {
    #[cfg(windows)]
    {
        let Ok(wide) = encode_wide_os(OsStr::new(class_name)) else {
            return UserCall::Failed(87);
        };
        user_call(ffi::try_find_window(&wide))
    }
    #[cfg(unix)]
    {
        let _ = class_name;
        UserCall::User32Unavailable(38) // ENOSYS
    }
}

/// Loads user32 at run time and returns the name of the desktop the calling
/// thread is connected to (which connects it, if it was not yet).
pub fn attempt_thread_desktop_name() -> Result<String, UserCall> {
    #[cfg(windows)]
    {
        match ffi::thread_desktop_name() {
            (1, name, _) => Ok(name),
            (0, _, err) => Err(UserCall::Failed(err)),
            (_, _, err) => Err(UserCall::User32Unavailable(err)),
        }
    }
    #[cfg(unix)]
    {
        Err(UserCall::User32Unavailable(38)) // ENOSYS
    }
}

#[cfg(windows)]
fn user_call((rc, err): (i32, u32)) -> UserCall {
    match rc {
        1 => UserCall::Succeeded,
        0 => UserCall::Failed(err),
        _ => UserCall::User32Unavailable(err),
    }
}

/// Adds an access-allowed ACE granting `sid` (string form, such as a child's
/// [`SandboxedProcess::app_container_sid`]) read access to the file or
/// directory at `path`. This is how a broker hands one specific object to an
/// AppContainer child.
pub fn grant_read<P: AsRef<Path>>(path: P, sid: &str) -> Result<(), u32> {
    #[cfg(windows)]
    {
        let path_wide = encode_wide_os(path.as_ref().as_os_str()).map_err(|_| 87u32)?;
        let sid_wide = encode_wide_os(OsStr::new(sid)).map_err(|_| 87u32)?;
        ffi::grant_read(&path_wide, &sid_wide)
    }
    #[cfg(unix)]
    {
        let _ = (path, sid);
        Err(38) // ENOSYS
    }
}

/// Returns the package SID that `DeriveAppContainerSidFromAppContainerName`
/// gives `name`, which is what [`AppContainer::Named`] runs the child as.
pub fn app_container_sid_for_name(name: &str) -> Result<String, u32> {
    #[cfg(windows)]
    {
        let wide = encode_wide_os(OsStr::new(name)).map_err(|_| 87u32)?;
        ffi::app_container_sid(&wide)
    }
    #[cfg(unix)]
    {
        let _ = name;
        Err(38) // ENOSYS
    }
}

/// A registered AppContainer profile (`CreateAppContainerProfile`, with no
/// capabilities), deleted with `DeleteAppContainerProfile` on drop.
///
/// The sandbox does not need a profile: [`AppContainer::PerProcess`] and
/// [`AppContainer::Named`] derive the SID without registering anything. A
/// profile adds a per-container folder under
/// `%LOCALAPPDATA%\Packages\<name>` and registry hive, for a broker that wants
/// to give a container persistent storage of its own.
pub struct AppContainerProfile {
    name: String,
    sid: String,
    already_existed: bool,
    deleted: bool,
}

impl AppContainerProfile {
    /// Creates (or adopts an existing) profile named `name` (at most 64
    /// characters). Returns the Win32 error or HRESULT on failure.
    pub fn create(name: &str, display_name: &str, description: &str) -> Result<Self, u32> {
        #[cfg(windows)]
        {
            if name.is_empty() || name.chars().count() > 64 {
                return Err(87);
            }
            let name_w = encode_wide_os(OsStr::new(name)).map_err(|_| 87u32)?;
            let display_w = encode_wide_os(OsStr::new(display_name)).map_err(|_| 87u32)?;
            let desc_w = encode_wide_os(OsStr::new(description)).map_err(|_| 87u32)?;
            let (status, sid) = ffi::app_container_profile_create(&name_w, &display_w, &desc_w)?;
            Ok(Self {
                name: name.to_string(),
                sid,
                already_existed: status == 2,
                deleted: false,
            })
        }
        #[cfg(unix)]
        {
            let _ = (name, display_name, description);
            Err(38) // ENOSYS
        }
    }

    /// The profile's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The profile's package SID.
    pub fn sid(&self) -> &str {
        &self.sid
    }

    /// `true` if the profile was already registered before [`Self::create`].
    pub fn already_existed(&self) -> bool {
        self.already_existed
    }

    /// Deletes the profile now, reporting failure (drop ignores it).
    pub fn delete(mut self) -> Result<(), u32> {
        self.deleted = true;
        delete_app_container_profile(&self.name)
    }
}

impl Drop for AppContainerProfile {
    fn drop(&mut self) {
        if !self.deleted {
            self.deleted = true;
            let _ = delete_app_container_profile(&self.name);
        }
    }
}

/// Deletes the AppContainer profile named `name`; succeeds if none exists.
pub fn delete_app_container_profile(name: &str) -> Result<(), u32> {
    #[cfg(windows)]
    {
        let wide = encode_wide_os(OsStr::new(name)).map_err(|_| 87u32)?;
        ffi::app_container_profile_delete(&wide)
    }
    #[cfg(unix)]
    {
        let _ = name;
        Err(38) // ENOSYS
    }
}

/// Returns `true` if a Windows process with `pid` currently exists and has not
/// exited.
pub fn is_process_alive(pid: u32) -> bool {
    ffi::pid_is_alive(pid)
}

fn validate_extra_env_key(key: &str, seen: &mut Vec<String>) -> Result<(), Error> {
    if key.is_empty() || key.contains('=') || key.contains('\0') {
        return Err(Error::InvalidArgument(
            "environment variable name must be non-empty and contain no '=' or NUL",
        ));
    }
    if key.eq_ignore_ascii_case(ENV_IPC_READ_HANDLE)
        || key.eq_ignore_ascii_case(ENV_IPC_WRITE_HANDLE)
    {
        return Err(Error::InvalidArgument(
            "cannot override reserved sandbox IPC environment variables",
        ));
    }
    let upper = key.to_ascii_uppercase();
    if seen.iter().any(|existing| existing == &upper) {
        return Err(Error::InvalidArgument(
            "duplicate environment variable name in SpawnOptions",
        ));
    }
    seen.push(upper);
    Ok(())
}

#[cfg(unix)]
fn encode_cstr_os(text: &OsStr) -> Result<CString, Error> {
    CString::new(text.as_bytes())
        .map_err(|_| Error::InvalidArgument("string contains embedded NUL"))
}

#[cfg(windows)]
fn encode_wide_os(text: &OsStr) -> Result<Vec<u16>, Error> {
    let mut out = Vec::new();
    for unit in text.encode_wide() {
        if unit == 0 {
            return Err(Error::InvalidArgument("string contains embedded NUL"));
        }
        out.push(unit);
    }
    out.push(0);
    Ok(out)
}

/// Formats a Windows `CreateProcessW` command line following MSVC
/// `CommandLineToArgvW` quoting and backslash-escaping rules.
#[cfg(windows)]
fn build_command_line(exe: &OsStr, args: &[&str]) -> Result<Vec<u16>, Error> {
    let mut cmd = Vec::new();
    append_quoted_wide(&mut cmd, exe.encode_wide())?;
    for arg in args {
        cmd.push(b' ' as u16);
        append_quoted_wide(&mut cmd, arg.encode_utf16())?;
    }
    cmd.push(0);
    Ok(cmd)
}

#[cfg(windows)]
fn append_quoted_wide<I>(out: &mut Vec<u16>, iter: I) -> Result<(), Error>
where
    I: IntoIterator<Item = u16>,
{
    let units: Vec<u16> = iter.into_iter().collect();
    if units.contains(&0) {
        return Err(Error::InvalidArgument("argument contains embedded NUL"));
    }

    let needs_quotes = units.is_empty()
        || units
            .iter()
            .any(|&u| u == b' ' as u16 || u == b'\t' as u16 || u == b'"' as u16);
    if !needs_quotes {
        out.extend_from_slice(&units);
        return Ok(());
    }

    out.push(b'"' as u16);
    let mut backslashes = 0usize;
    for &u in &units {
        if u == b'\\' as u16 {
            backslashes += 1;
        } else if u == b'"' as u16 {
            for _ in 0..(backslashes * 2 + 1) {
                out.push(b'\\' as u16);
            }
            out.push(b'"' as u16);
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                out.push(b'\\' as u16);
            }
            backslashes = 0;
            out.push(u);
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push(b'\\' as u16);
    }
    out.push(b'"' as u16);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    fn decode(units: &[u16]) -> String {
        let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        String::from_utf16_lossy(&units[..end])
    }

    #[cfg(windows)]
    #[test]
    fn command_line_quoting_handles_spaces_quotes_and_backslashes() {
        let cmd = build_command_line(
            OsStr::new(r"C:\Program Files\Feather\probe.exe"),
            &["plain", "two words", r#"say "hi""#, r#"C:\dir\"#, ""],
        )
        .expect("quote");
        assert_eq!(
            decode(&cmd),
            r#""C:\Program Files\Feather\probe.exe" plain "two words" "say \"hi\"" C:\dir\ """#
        );
    }

    #[cfg(windows)]
    #[test]
    fn command_line_rejects_embedded_nul() {
        assert!(matches!(
            build_command_line(OsStr::new("probe.exe"), &["bad\0arg"]),
            Err(Error::InvalidArgument(_))
        ));
    }

    #[test]
    fn spawn_rejects_empty_exe_and_zero_memory_limit() {
        let policy = SandboxPolicy::content_process(0);
        assert!(matches!(
            SandboxedProcess::spawn("probe.exe", &[], &policy),
            Err(Error::InvalidArgument(_))
        ));
        let ok_policy = SandboxPolicy::content_process(64 * 1024 * 1024);
        assert!(matches!(
            SandboxedProcess::spawn("", &[], &ok_policy),
            Err(Error::InvalidArgument(_))
        ));
    }

    #[test]
    fn spawn_rejects_bad_app_container_settings() {
        let lpac_without_container =
            SandboxPolicy::minimal().with_less_privileged_app_container(true);
        assert!(matches!(
            SandboxedProcess::spawn("probe.exe", &[], &lpac_without_container),
            Err(Error::InvalidArgument(_))
        ));
        let long_name = SandboxPolicy::minimal().with_app_container(AppContainer::Named(
            "a-name-that-is-much-longer-than-the-sixty-four-characters-windows-allows",
        ));
        assert!(matches!(
            SandboxedProcess::spawn("probe.exe", &[], &long_name),
            Err(Error::InvalidArgument(_))
        ));
    }

    #[test]
    fn probe_current_process_reports_nonzero_integrity() {
        let probe = probe_current_process();
        assert!(probe.integrity_rid >= SECURITY_MANDATORY_LOW_RID);
        assert!(!probe.is_app_container);
        assert!(probe.enabled_group_count > 0);
        assert!(is_process_alive(std::process::id()));
    }

    #[cfg(windows)]
    #[test]
    fn app_container_sid_derivation_is_stable_and_distinct() {
        let a = app_container_sid_for_name("Feather.SandboxTest.Derive.A").expect("derive A");
        let a2 = app_container_sid_for_name("Feather.SandboxTest.Derive.A").expect("derive A");
        let b = app_container_sid_for_name("Feather.SandboxTest.Derive.B").expect("derive B");
        assert!(a.starts_with("S-1-15-2-"), "{a}");
        assert_eq!(a, a2);
        assert_ne!(a, b);
    }

    #[test]
    fn spawn_nonexistent_executable_returns_spawn_error_cleanly() {
        let policy = SandboxPolicy::content_process(64 * 1024 * 1024);
        #[cfg(windows)]
        let missing = r"C:\nonexistent_feather_sandbox_dir\missing_binary_99999.exe";
        #[cfg(unix)]
        let missing = "/nonexistent_feather_sandbox_dir/missing_binary_99999";
        let err = SandboxedProcess::spawn(missing, &[], &policy)
            .err()
            .expect("missing binary must fail");
        assert!(matches!(err, Error::Spawn { code } if code != 0), "{err:?}");
    }

    #[test]
    fn spawn_options_rejects_reserved_duplicate_and_escalated_shm_inputs() {
        let policy = SandboxPolicy::content_process(64 * 1024 * 1024);
        let shm_a = SharedMemory::create(4096).expect("shm_a");
        let shm_b = SharedMemory::create(4096).expect("shm_b");
        let shm_ro = shm_a.duplicate(true).expect("shm_ro");

        // Cannot share a read-only SharedMemory as ReadWrite.
        let escalated = SpawnOptions::new().with_shared_memory(&shm_ro, ShmAccess::ReadWrite);
        assert!(matches!(
            SandboxedProcess::spawn_with_options("probe.exe", &[], &policy, &escalated),
            Err(Error::InvalidArgument(_))
        ));

        // Duplicate default FEATHER_SHM_HANDLE env var rejected.
        let dup_shm = SpawnOptions::new()
            .with_shared_memory(&shm_a, ShmAccess::ReadOnly)
            .with_shared_memory(&shm_b, ShmAccess::ReadOnly);
        assert!(matches!(
            SandboxedProcess::spawn_with_options("probe.exe", &[], &policy, &dup_shm),
            Err(Error::InvalidArgument(_))
        ));

        // Overriding reserved IPC env vars rejected (case-insensitive).
        let bad_ipc_env = SpawnOptions::new().with_env("feather_sandbox_ipc_read", "123");
        assert!(matches!(
            SandboxedProcess::spawn_with_options("probe.exe", &[], &policy, &bad_ipc_env),
            Err(Error::InvalidArgument(_))
        ));

        // Invalid '=' in env key rejected.
        let bad_key = SpawnOptions::new().with_env("BAD=KEY", "1");
        assert!(matches!(
            SandboxedProcess::spawn_with_options("probe.exe", &[], &policy, &bad_key),
            Err(Error::InvalidArgument(_))
        ));
    }
}
