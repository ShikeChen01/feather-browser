// C interface of the Windows content-process sandbox layer.
#pragma once

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// Stage at which a sandbox launch or process operation failed.
enum FeatherSandboxStage {
  FEATHER_SANDBOX_OK = 0,
  FEATHER_SANDBOX_INVALID_ARG = 1,
  FEATHER_SANDBOX_PIPE = 2,
  FEATHER_SANDBOX_TOKEN = 3,
  FEATHER_SANDBOX_JOB = 4,
  FEATHER_SANDBOX_ATTRIBUTES = 5,
  FEATHER_SANDBOX_SPAWN = 6,
  FEATHER_SANDBOX_ASSIGN_JOB = 7,
  FEATHER_SANDBOX_RESUME = 8,
  FEATHER_SANDBOX_MEMORY = 9,
  FEATHER_SANDBOX_WAIT = 10,
  FEATHER_SANDBOX_KILL = 11,
  FEATHER_SANDBOX_APP_CONTAINER = 12,
  FEATHER_SANDBOX_DESKTOP = 13,
  FEATHER_SANDBOX_SHM = 14,
};

// Status codes for blocking pipe read/write helpers.
enum FeatherIpcStatus {
  FEATHER_IPC_OK = 0,
  FEATHER_IPC_EOF = 1,
  FEATHER_IPC_PARTIAL_EOF = 2,
  FEATHER_IPC_IO_ERROR = 3,
  FEATHER_IPC_INVALID_HANDLE = 4,
};

// Status codes for shared-memory section creation, mapping, and validation.
enum FeatherShmStatus {
  FEATHER_SHM_OK = 0,
  FEATHER_SHM_INVALID_ARG = 1,
  FEATHER_SHM_INVALID_HANDLE = 2,
  FEATHER_SHM_CREATE_FAILED = 3,
  FEATHER_SHM_MAP_FAILED = 4,
  FEATHER_SHM_SIZE_MISMATCH = 5,
  FEATHER_SHM_DUPLICATE_FAILED = 6,
};

// Length (in UTF-16 units, including the NUL) of the fixed text buffers.
#define FEATHER_SANDBOX_TEXT_CAP 192

// Maximum allowed shared-memory section size (64 MiB).
#define FEATHER_SANDBOX_MAX_SHM_BYTES (64u * 1024u * 1024u)

// Maximum number of extra inheritable handles passed per spawned child.
#define FEATHER_SANDBOX_MAX_EXTRA_HANDLES 32

// Maximum number of extra environment pairs passed per spawned child.
#define FEATHER_SANDBOX_MAX_EXTRA_ENV 64

// Sandbox configuration passed when spawning a content process.
typedef struct FeatherSandboxPolicy {
  uint8_t prohibit_dynamic_code;
  uint8_t block_child_processes;
  uint8_t low_integrity_restricted_token;
  uint8_t strict_handle_checks;
  uint8_t disable_extension_points;
  uint8_t block_non_microsoft_binaries;
  uint8_t has_job_memory_limit;
  // 0 = no AppContainer, 1 = AppContainer (zero capabilities).
  uint8_t app_container;
  // Opt out of ALL APPLICATION PACKAGES (a "less privileged" AppContainer).
  uint8_t less_privileged_app_container;
  // Private window station + desktop for the child.
  uint8_t alternate_desktop;
  // PROCESS_CREATION_MITIGATION_POLICY_WIN32K_SYSTEM_CALL_DISABLE_ALWAYS_ON.
  uint8_t win32k_lockdown;
  // No remote images, no Low-label images, prefer System32.
  uint8_t image_load_restrictions;
  uint8_t disable_non_system_fonts;
  uint8_t control_flow_guard;
  uint8_t cet_shadow_stacks;
  // Bottom-up + high-entropy ASLR, forced relocation, heap terminate.
  uint8_t aslr_and_heap_hardening;
  size_t job_memory_limit_bytes;
  // AppContainer name the SID is derived from; null = a fresh name per launch.
  const wchar_t* app_container_name;
} FeatherSandboxPolicy;

// One extra shared-memory section handle to pass into the child via
// PROC_THREAD_ATTRIBUTE_HANDLE_LIST (duplicated with least-privilege access).
typedef struct FeatherExtraHandle {
  void* source_handle;
  size_t byte_size;
  // Optional NUL-terminated env var name receiving the child's handle value.
  const wchar_t* handle_env;
  // Optional NUL-terminated env var name receiving `byte_size`.
  const wchar_t* size_env;
  // 1 = FILE_MAP_READ only; 0 = FILE_MAP_READ | FILE_MAP_WRITE.
  uint8_t read_only;
  uint8_t reserved[7];
} FeatherExtraHandle;

// One extra key=value environment entry injected into the child.
typedef struct FeatherEnvPair {
  const wchar_t* key;
  const wchar_t* value;
} FeatherEnvPair;

// Optional extra inheritable handles and environment variables for spawning.
typedef struct FeatherSandboxSpawnOptions {
  const FeatherExtraHandle* extra_handles;
  size_t extra_handle_count;
  const FeatherEnvPair* extra_env;
  size_t extra_env_count;
} FeatherSandboxSpawnOptions;

// Mapped shared-memory section returned by feather_sandbox_shm_*.
typedef struct FeatherShmMapping {
  void* handle;
  void* view;
  size_t size;
  uint8_t read_only;
  uint8_t reserved[7];
} FeatherShmMapping;

// Output of feather_sandbox_spawn / feather_sandbox_spawn_ex. On success
// (return 1), the caller owns `process`, `ipc_read`, and `ipc_write`. On
// failure (return 0), all handles are null and `stage` + `error` describe the
// Win32 failure.
typedef struct FeatherSandboxSpawnResult {
  uint32_t stage;
  uint32_t error;
  uint32_t pid;
  void* process;
  void* ipc_read;
  void* ipc_write;
  // NUL-terminated AppContainer SID string ("S-1-15-2-..."), empty if none.
  wchar_t app_container_sid[FEATHER_SANDBOX_TEXT_CAP];
  // NUL-terminated "winsta\desktop" the child was given, empty if inherited.
  wchar_t desktop[FEATHER_SANDBOX_TEXT_CAP];
  // Number of valid entries in `inherited_handles`.
  uint32_t inherited_handle_count;
  uint32_t reserved;
  // Child-side numeric handle values of each extra handle, in input order.
  uint64_t inherited_handles[FEATHER_SANDBOX_MAX_EXTRA_HANDLES];
} FeatherSandboxSpawnResult;

// Memory counters queried from the process and its Job Object.
typedef struct FeatherProcessMemory {
  size_t private_bytes;
  size_t peak_private_bytes;
  size_t working_set_bytes;
  size_t peak_working_set_bytes;
} FeatherProcessMemory;

// Active security posture of the calling process.
typedef struct FeatherSecurityProbe {
  uint8_t acg_policy_enabled;
  uint8_t acg_rwx_blocked;
  uint8_t in_job;
  uint8_t child_process_restricted;
  uint8_t strict_handle_checks;
  uint8_t extension_points_disabled;
  uint8_t microsoft_signed_only;
  uint8_t is_app_container;
  uint8_t win32k_disabled;
  uint8_t image_load_no_remote;
  uint8_t image_load_no_low_label;
  uint8_t image_load_prefer_system32;
  uint8_t non_system_fonts_disabled;
  uint8_t control_flow_guard;
  uint8_t cet_shadow_stacks;
  uint8_t bottom_up_aslr;
  uint8_t high_entropy_aslr;
  uint8_t force_relocate_images;
  uint8_t reserved[2];
  uint32_t acg_error_code;
  uint32_t integrity_rid;
  // Number of enabled (not deny-only) groups in the token, and the number of
  // privileges it still holds.
  uint32_t enabled_group_count;
  uint32_t privilege_count;
  wchar_t app_container_sid[FEATHER_SANDBOX_TEXT_CAP];
  // STARTUPINFO.lpDesktop as seen by this process (empty if none).
  wchar_t desktop[FEATHER_SANDBOX_TEXT_CAP];
} FeatherSecurityProbe;

// Spawns `exe_path` with `command_line` under `policy`, injecting only two
// inherited IPC pipe handles via PROC_THREAD_ATTRIBUTE_HANDLE_LIST.
// Returns 1 on success, 0 on failure.
int feather_sandbox_spawn(const wchar_t* exe_path,
                          const wchar_t* command_line,
                          const FeatherSandboxPolicy* policy,
                          FeatherSandboxSpawnResult* out);

// Spawns `exe_path` with `command_line` under `policy` plus optional extra
// inheritable shared-memory handles and environment pairs. Only the 2 IPC
// pipes plus the explicitly listed extra handles are placed in
// PROC_THREAD_ATTRIBUTE_HANDLE_LIST. Returns 1 on success, 0 on failure.
int feather_sandbox_spawn_ex(const wchar_t* exe_path,
                             const wchar_t* command_line,
                             const FeatherSandboxPolicy* policy,
                             const FeatherSandboxSpawnOptions* options,
                             FeatherSandboxSpawnResult* out);

// Closes the Job Object (triggering JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE), waits
// briefly for process exit, closes the process handle, the private desktop and
// window station, and frees `process`.
void feather_sandbox_process_destroy(void* process);

// Waits up to `timeout_ms` (0 = non-blocking poll) for the process to exit.
// Returns 1 if exited (*out_exit_code set), 0 if still running, -1 on error.
int feather_sandbox_process_wait(void* process,
                                 uint32_t timeout_ms,
                                 uint32_t* out_exit_code,
                                 uint32_t* out_error);

// Terminates the Job Object (and process) immediately. Returns 1 on success.
int feather_sandbox_process_kill(void* process, uint32_t* out_error);

// Queries current and peak memory counters. Returns 1 on success, 0 on failure.
int feather_sandbox_process_memory(void* process, FeatherProcessMemory* out);

// Returns 1 if a process with `pid` currently exists and has not exited.
int feather_sandbox_pid_is_alive(uint32_t pid);

// Probes the current process's mitigations, token, and Job membership,
// including a live VirtualAlloc(PAGE_EXECUTE_READWRITE) check.
void feather_sandbox_probe_current(FeatherSecurityProbe* out);

// Attempts VirtualAlloc(4096, MEM_COMMIT|MEM_RESERVE, PAGE_EXECUTE_READWRITE).
// Immediately frees the page if allocation succeeded.
// Returns 1 if RWX succeeded (NOT blocked), 0 if blocked/failed (*out_error set).
int feather_sandbox_try_virtual_alloc_rwx(uint32_t* out_error);

// Allocates a RW page then attempts VirtualProtect(..., PAGE_EXECUTE_READ).
// Returns 1 if RX promotion succeeded (NOT blocked), 0 if blocked/failed.
int feather_sandbox_try_virtual_protect_rx(uint32_t* out_error);

// Attempts CreateProcessW(..., CREATE_SUSPENDED) on `exe_path`. If creation
// succeeds, terminates the suspended child immediately and returns 1.
// If blocked/failed, returns 0 with *out_error = GetLastError().
int feather_sandbox_try_spawn_child(const wchar_t* exe_path,
                                    const wchar_t* command_line,
                                    uint32_t* out_error);

// Attempts OpenProcess(`access`, FALSE, `pid`). Closes the handle and returns 1
// if it opened, 0 with *out_error set otherwise.
int feather_sandbox_try_open_process(uint32_t pid, uint32_t access, uint32_t* out_error);

// Loads user32.dll at run time and attempts OpenWindowStationW(`name`).
// Returns 1 if it opened, 0 if denied (*out_error set), -1 if user32 could not
// be loaded or initialised (*out_error set).
int feather_sandbox_try_open_window_station(const wchar_t* name, uint32_t* out_error);

// Loads user32.dll at run time and calls FindWindowW(`class_name`, NULL).
// Returns 1 if a window was found, 0 if not (*out_error set), -1 if user32
// could not be loaded or initialised (*out_error set).
int feather_sandbox_try_find_window(const wchar_t* class_name, uint32_t* out_error);

// Loads user32.dll at run time and writes the name of the calling thread's
// desktop (GetThreadDesktop + UOI_NAME) into `name_out` (capacity
// FEATHER_SANDBOX_TEXT_CAP). Returns 1 on success, 0 on failure, -1 if user32
// could not be loaded or initialised (*out_error set).
int feather_sandbox_thread_desktop_name(wchar_t* name_out, uint32_t* out_error);

// Adds an ACE granting `sid_string` (SDDL SID form) FILE_GENERIC_READ on the
// file or directory at `path`. Returns 1 on success, 0 with *out_error set.
int feather_sandbox_grant_read(const wchar_t* path,
                               const wchar_t* sid_string,
                               uint32_t* out_error);

// Derives the AppContainer SID for `name` and writes it as a string into
// `sid_out` (capacity FEATHER_SANDBOX_TEXT_CAP). Returns 1 on success, 0 with
// *out_error set (an HRESULT or Win32 code).
int feather_sandbox_app_container_sid(const wchar_t* name,
                                      wchar_t* sid_out,
                                      uint32_t* out_error);

// Creates an AppContainer profile with no capabilities. Returns 1 if created,
// 2 if it already existed, 0 on failure (*out_error = HRESULT). `sid_out`
// (capacity FEATHER_SANDBOX_TEXT_CAP) receives the SID string on success.
int feather_sandbox_app_container_profile_create(const wchar_t* name,
                                                 const wchar_t* display_name,
                                                 const wchar_t* description,
                                                 wchar_t* sid_out,
                                                 uint32_t* out_error);

// Deletes an AppContainer profile. Returns 1 on success (or if it did not
// exist), 0 with *out_error = HRESULT.
int feather_sandbox_app_container_profile_delete(const wchar_t* name, uint32_t* out_error);

// Creates two connected anonymous pipes for bidirectional in-process IPC.
// Returns 1 on success, 0 on failure with *out_error set.
int feather_sandbox_pipe_pair(void** a_read,
                              void** a_write,
                              void** b_read,
                              void** b_write,
                              uint32_t* out_error);

// Validates that `handle` is an open pipe handle and clears HANDLE_FLAG_INHERIT.
// Returns 1 if valid, 0 otherwise with *out_error set.
int feather_sandbox_validate_pipe_handle(void* handle, uint32_t* out_error);

// Reads exact `len` bytes from pipe `handle`.
int feather_sandbox_pipe_read_exact(void* handle,
                                    uint8_t* buf,
                                    size_t len,
                                    uint32_t* out_error);

// Writes exact `len` bytes to pipe `handle`.
int feather_sandbox_pipe_write_exact(void* handle,
                                     const uint8_t* buf,
                                     size_t len,
                                     uint32_t* out_error);

// Closes a Windows handle safely (no-op for NULL / INVALID_HANDLE_VALUE).
void feather_sandbox_handle_close(void* handle);

// Creates a non-inheritable anonymous pagefile-backed shared-memory section of
// `size` bytes (1 ..= FEATHER_SANDBOX_MAX_SHM_BYTES), maps a read-write view,
// and verifies the mapped region with VirtualQuery. Returns FeatherShmStatus.
int feather_sandbox_shm_create(size_t size,
                               FeatherShmMapping* out,
                               uint32_t* out_error);

// Maps an inherited section handle of `size` bytes (read-only if `read_only`
// is non-zero), verifying the mapped region via VirtualQuery and clearing
// HANDLE_FLAG_INHERIT on success. Does NOT close `raw_handle` on failure.
// Returns FeatherShmStatus.
int feather_sandbox_shm_open_inherited(void* raw_handle,
                                       size_t size,
                                       uint8_t read_only,
                                       FeatherShmMapping* out,
                                       uint32_t* out_error);

// Duplicates `source_handle` within the current process (non-inheritable, with
// FILE_MAP_READ or FILE_MAP_READ | FILE_MAP_WRITE) and maps a verified view.
// Returns FeatherShmStatus.
int feather_sandbox_shm_duplicate(void* source_handle,
                                  size_t size,
                                  uint8_t read_only,
                                  FeatherShmMapping* out,
                                  uint32_t* out_error);

// Duplicates `source_handle` within the current process (non-inheritable) with
// FILE_MAP_READ or FILE_MAP_READ | FILE_MAP_WRITE without mapping a view.
// Returns FeatherShmStatus.
int feather_sandbox_shm_duplicate_raw(void* source_handle,
                                      uint8_t read_only,
                                      void** out_handle,
                                      uint32_t* out_error);

// Unmaps `view` (if non-null) and closes `handle` (if valid).
void feather_sandbox_shm_close(void* view, void* handle);

// Queries the current process's open OS handle count via GetProcessHandleCount.
// Returns 1 on success, 0 on failure.
int feather_sandbox_current_handle_count(uint32_t* out_count);

#ifdef __cplusplus
}
#endif
