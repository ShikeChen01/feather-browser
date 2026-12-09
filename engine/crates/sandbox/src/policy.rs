//! Sandbox policy definitions for Feather content processes.

use crate::ffi::RawSandboxPolicy;

/// Default per-process private memory cap for content processes (256 MiB).
pub const DEFAULT_CONTENT_MEMORY_LIMIT: usize = 256 * 1024 * 1024;

/// Which AppContainer (if any) the child runs in.
///
/// An AppContainer adds a second, default-deny access check to every
/// securable object: besides the user and groups, the DACL must also grant
/// the container's package SID, one of its capabilities (Feather grants
/// none), or `ALL APPLICATION PACKAGES`. The user's files, other processes,
/// and the network (which Windows Filtering Platform gates on the
/// `internetClient`/`privateNetworkClientServer` capabilities) all fail that
/// check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppContainer {
    /// No AppContainer: only the restricted token and mitigations apply.
    Disabled,
    /// A fresh package SID derived from a unique name for every launch, so no
    /// two content processes share a SID. No profile is created.
    PerProcess,
    /// The package SID derived from this name (the same SID a profile of this
    /// name has; see [`crate::AppContainerProfile`]). At most 64 characters.
    Named(&'static str),
}

/// Security and resource isolation policy applied when launching a sandboxed
/// Windows content process.
///
/// Every process launched through [`crate::SandboxedProcess::spawn`] is always
/// assigned to a dedicated Windows Job Object configured with
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, `JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION`,
/// and `JOB_OBJECT_UILIMIT_ALL`, and inherits strictly the two IPC pipe handles
/// via `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SandboxPolicy {
    /// Enables Windows Kernel Arbitrary Code Guard (ACG):
    /// `PROCESS_CREATION_MITIGATION_POLICY_PROHIBIT_DYNAMIC_CODE_ALWAYS_ON`.
    ///
    /// Blocks `VirtualAlloc(..., PAGE_EXECUTE_READWRITE)` and
    /// `VirtualProtect(..., PAGE_EXECUTE_*)` at the kernel level with
    /// `ERROR_DYNAMIC_CODE_BLOCKED` (1655). Feather's JIT-free JavaScript
    /// interpreter never requires writable executable pages.
    pub prohibit_dynamic_code: bool,

    /// Prohibits the sandboxed process from spawning any child processes via
    /// `PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY`
    /// (`PROCESS_CREATION_CHILD_PROCESS_RESTRICTED`) and Job Object
    /// `ActiveProcessLimit = 1`.
    pub block_child_processes: bool,

    /// Runs the child under a restricted primary token created with
    /// `CreateRestrictedToken(..., DISABLE_MAX_PRIVILEGE, ...)` lowered to
    /// `SECURITY_MANDATORY_LOW_RID` (`S-1-16-4096` / `0x1000`). With an
    /// AppContainer the kernel builds the lowbox token from this token.
    pub low_integrity_restricted_token: bool,

    /// Runs the child in an AppContainer with zero capabilities.
    pub app_container: AppContainer,

    /// Opts the AppContainer out of `ALL APPLICATION PACKAGES`
    /// (`PROCESS_CREATION_ALL_APPLICATION_PACKAGES_OPT_OUT`), a "less
    /// privileged AppContainer": objects granted to every app (much of the
    /// registry and `%ProgramFiles%`, many device interfaces) are refused too.
    /// Requires an AppContainer.
    pub less_privileged_app_container: bool,

    /// Gives the child its own window station and desktop, created for it and
    /// closed when it exits, instead of the user's `WinSta0\Default`.
    pub alternate_desktop: bool,

    /// Win32k lockdown
    /// (`PROCESS_CREATION_MITIGATION_POLICY_WIN32K_SYSTEM_CALL_DISABLE_ALWAYS_ON`):
    /// every `win32k.sys` system call (USER and GDI) fails, so the kernel's
    /// largest attack surface is out of reach. Only for processes that do not
    /// draw; drawing stays in the broker.
    pub win32k_lockdown: bool,

    /// Refuses images from remote (UNC/WebDAV) paths and images with a Low
    /// mandatory label, and searches System32 before the application folder.
    pub image_load_restrictions: bool,

    /// `PROCESS_CREATION_MITIGATION_POLICY_FONT_DISABLE_ALWAYS_ON`: GDI will
    /// not load fonts outside `%windir%\Fonts`.
    pub disable_non_system_fonts: bool,

    /// `PROCESS_CREATION_MITIGATION_POLICY_CONTROL_FLOW_GUARD_ALWAYS_ON`.
    /// Takes effect only for images built with `/guard:cf`.
    pub control_flow_guard: bool,

    /// CET user-mode shadow stacks
    /// (`PROCESS_CREATION_MITIGATION_POLICY2_CET_USER_SHADOW_STACKS_ALWAYS_ON`,
    /// compatibility mode). A no-op on CPUs without CET.
    pub cet_shadow_stacks: bool,

    /// Bottom-up and high-entropy ASLR, forced relocation of images, and
    /// terminate-on-heap-corruption.
    pub aslr_and_heap_hardening: bool,

    /// Hard per-process (and job-wide) private commit memory limit enforced by
    /// the Windows Job Object (`JOB_OBJECT_LIMIT_PROCESS_MEMORY`).
    pub job_memory_limit_bytes: Option<usize>,

    /// Enables `PROCESS_CREATION_MITIGATION_POLICY_STRICT_HANDLE_CHECKS_ALWAYS_ON`
    /// so invalid or double-closed handle references raise an exception immediately.
    pub strict_handle_checks: bool,

    /// Enables `PROCESS_CREATION_MITIGATION_POLICY_EXTENSION_POINT_DISABLE_ALWAYS_ON`
    /// to block legacy AppInit DLLs, global hooks, and Winsock LSP injection.
    pub disable_extension_points: bool,

    /// Enables `PROCESS_CREATION_MITIGATION_POLICY_BLOCK_NON_MICROSOFT_BINARIES_ALWAYS_ON`
    /// to block loading DLLs not signed by Microsoft.
    ///
    /// Defaults to `false` in [`SandboxPolicy::content_process`] so local dev
    /// and test builds work cleanly; opt in for signed production builds.
    pub block_non_microsoft_binaries: bool,
}

impl SandboxPolicy {
    /// Recommended hardened policy for untrusted web content processes that
    /// do not draw.
    ///
    /// A per-process AppContainer with no capabilities on top of the
    /// Low-integrity restricted token, a private window station and desktop,
    /// Win32k lockdown, Kernel ACG, child-process blocking, image-load, font,
    /// CFG, CET, ASLR and heap mitigations, strict handle checks,
    /// extension-point disable, and the Job Object memory cap, kill-on-close
    /// and UI limits. `block_non_microsoft_binaries` stays `false` for
    /// unsigned local/test binaries, and `less_privileged_app_container` stays
    /// `false` (see the README for what it adds).
    pub const fn content_process(memory_limit_bytes: usize) -> Self {
        Self {
            prohibit_dynamic_code: true,
            block_child_processes: true,
            low_integrity_restricted_token: true,
            app_container: AppContainer::PerProcess,
            less_privileged_app_container: false,
            alternate_desktop: true,
            win32k_lockdown: true,
            image_load_restrictions: true,
            disable_non_system_fonts: true,
            control_flow_guard: true,
            cet_shadow_stacks: true,
            aslr_and_heap_hardening: true,
            job_memory_limit_bytes: Some(memory_limit_bytes),
            strict_handle_checks: true,
            disable_extension_points: true,
            block_non_microsoft_binaries: false,
        }
    }

    /// Minimal policy with mitigations and token restriction disabled (still
    /// bounded by a kill-on-close Job Object and explicit IPC handle list).
    /// Useful for differential testing against [`SandboxPolicy::content_process`].
    pub const fn minimal() -> Self {
        Self {
            prohibit_dynamic_code: false,
            block_child_processes: false,
            low_integrity_restricted_token: false,
            app_container: AppContainer::Disabled,
            less_privileged_app_container: false,
            alternate_desktop: false,
            win32k_lockdown: false,
            image_load_restrictions: false,
            disable_non_system_fonts: false,
            control_flow_guard: false,
            cet_shadow_stacks: false,
            aslr_and_heap_hardening: false,
            job_memory_limit_bytes: None,
            strict_handle_checks: false,
            disable_extension_points: false,
            block_non_microsoft_binaries: false,
        }
    }

    pub const fn with_prohibit_dynamic_code(mut self, enabled: bool) -> Self {
        self.prohibit_dynamic_code = enabled;
        self
    }

    pub const fn with_block_child_processes(mut self, enabled: bool) -> Self {
        self.block_child_processes = enabled;
        self
    }

    pub const fn with_low_integrity_restricted_token(mut self, enabled: bool) -> Self {
        self.low_integrity_restricted_token = enabled;
        self
    }

    pub const fn with_app_container(mut self, app_container: AppContainer) -> Self {
        self.app_container = app_container;
        self
    }

    pub const fn with_less_privileged_app_container(mut self, enabled: bool) -> Self {
        self.less_privileged_app_container = enabled;
        self
    }

    pub const fn with_alternate_desktop(mut self, enabled: bool) -> Self {
        self.alternate_desktop = enabled;
        self
    }

    pub const fn with_win32k_lockdown(mut self, enabled: bool) -> Self {
        self.win32k_lockdown = enabled;
        self
    }

    pub const fn with_image_load_restrictions(mut self, enabled: bool) -> Self {
        self.image_load_restrictions = enabled;
        self
    }

    pub const fn with_disable_non_system_fonts(mut self, enabled: bool) -> Self {
        self.disable_non_system_fonts = enabled;
        self
    }

    pub const fn with_control_flow_guard(mut self, enabled: bool) -> Self {
        self.control_flow_guard = enabled;
        self
    }

    pub const fn with_cet_shadow_stacks(mut self, enabled: bool) -> Self {
        self.cet_shadow_stacks = enabled;
        self
    }

    pub const fn with_aslr_and_heap_hardening(mut self, enabled: bool) -> Self {
        self.aslr_and_heap_hardening = enabled;
        self
    }

    pub const fn with_job_memory_limit_bytes(mut self, limit: Option<usize>) -> Self {
        self.job_memory_limit_bytes = limit;
        self
    }

    pub const fn with_strict_handle_checks(mut self, enabled: bool) -> Self {
        self.strict_handle_checks = enabled;
        self
    }

    pub const fn with_disable_extension_points(mut self, enabled: bool) -> Self {
        self.disable_extension_points = enabled;
        self
    }

    pub const fn with_block_non_microsoft_binaries(mut self, enabled: bool) -> Self {
        self.block_non_microsoft_binaries = enabled;
        self
    }

    /// The C layout of this policy. `app_container_name` is left null; the
    /// spawner points it at its own NUL-terminated copy of the name.
    pub(crate) const fn to_raw(self) -> RawSandboxPolicy {
        let (has_limit, limit_bytes) = match self.job_memory_limit_bytes {
            Some(bytes) => (1, bytes),
            None => (0, 0),
        };
        RawSandboxPolicy {
            prohibit_dynamic_code: self.prohibit_dynamic_code as u8,
            block_child_processes: self.block_child_processes as u8,
            low_integrity_restricted_token: self.low_integrity_restricted_token as u8,
            strict_handle_checks: self.strict_handle_checks as u8,
            disable_extension_points: self.disable_extension_points as u8,
            block_non_microsoft_binaries: self.block_non_microsoft_binaries as u8,
            has_job_memory_limit: has_limit,
            app_container: !matches!(self.app_container, AppContainer::Disabled) as u8,
            less_privileged_app_container: self.less_privileged_app_container as u8,
            alternate_desktop: self.alternate_desktop as u8,
            win32k_lockdown: self.win32k_lockdown as u8,
            image_load_restrictions: self.image_load_restrictions as u8,
            disable_non_system_fonts: self.disable_non_system_fonts as u8,
            control_flow_guard: self.control_flow_guard as u8,
            cet_shadow_stacks: self.cet_shadow_stacks as u8,
            aslr_and_heap_hardening: self.aslr_and_heap_hardening as u8,
            job_memory_limit_bytes: limit_bytes,
            app_container_name: std::ptr::null(),
        }
    }
}

impl Default for SandboxPolicy {
    fn default() -> Self {
        Self::content_process(DEFAULT_CONTENT_MEMORY_LIMIT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_process_preset_enables_hardened_defaults() {
        let policy = SandboxPolicy::content_process(64 * 1024 * 1024);
        assert!(policy.prohibit_dynamic_code);
        assert!(policy.block_child_processes);
        assert!(policy.low_integrity_restricted_token);
        assert_eq!(policy.app_container, AppContainer::PerProcess);
        assert!(!policy.less_privileged_app_container);
        assert!(policy.alternate_desktop);
        assert!(policy.win32k_lockdown);
        assert!(policy.image_load_restrictions);
        assert!(policy.disable_non_system_fonts);
        assert!(policy.control_flow_guard);
        assert!(policy.cet_shadow_stacks);
        assert!(policy.aslr_and_heap_hardening);
        assert_eq!(policy.job_memory_limit_bytes, Some(64 * 1024 * 1024));
        assert!(policy.strict_handle_checks);
        assert!(policy.disable_extension_points);
        assert!(!policy.block_non_microsoft_binaries);

        let raw = policy.to_raw();
        assert_eq!(raw.prohibit_dynamic_code, 1);
        assert_eq!(raw.block_child_processes, 1);
        assert_eq!(raw.low_integrity_restricted_token, 1);
        assert_eq!(raw.app_container, 1);
        assert_eq!(raw.less_privileged_app_container, 0);
        assert_eq!(raw.alternate_desktop, 1);
        assert_eq!(raw.win32k_lockdown, 1);
        assert_eq!(raw.image_load_restrictions, 1);
        assert_eq!(raw.strict_handle_checks, 1);
        assert_eq!(raw.disable_extension_points, 1);
        assert_eq!(raw.block_non_microsoft_binaries, 0);
        assert_eq!(raw.has_job_memory_limit, 1);
        assert_eq!(raw.job_memory_limit_bytes, 64 * 1024 * 1024);
        assert!(raw.app_container_name.is_null());
    }

    #[test]
    fn minimal_preset_disables_restrictions() {
        let policy = SandboxPolicy::minimal().with_block_non_microsoft_binaries(true);
        assert!(!policy.prohibit_dynamic_code);
        assert!(!policy.block_child_processes);
        assert!(!policy.low_integrity_restricted_token);
        assert_eq!(policy.app_container, AppContainer::Disabled);
        assert!(!policy.alternate_desktop);
        assert!(!policy.win32k_lockdown);
        assert_eq!(policy.job_memory_limit_bytes, None);
        assert!(!policy.strict_handle_checks);
        assert!(!policy.disable_extension_points);
        assert!(policy.block_non_microsoft_binaries);

        let raw = policy.to_raw();
        assert_eq!(raw.app_container, 0);
        assert_eq!(raw.has_job_memory_limit, 0);
        assert_eq!(raw.job_memory_limit_bytes, 0);
        assert_eq!(raw.block_non_microsoft_binaries, 1);
    }

    #[test]
    fn named_app_container_maps_to_raw_flag() {
        let policy = SandboxPolicy::minimal().with_app_container(AppContainer::Named("Feather.X"));
        assert_eq!(policy.to_raw().app_container, 1);
    }
}
