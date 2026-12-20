// C interface of the Unix (Linux + macOS) content-process sandbox layer.
#pragma once

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// Stage codes matching `native/feather_sandbox.h`.
enum FeatherUnixSandboxStage {
  FEATHER_UNIX_SANDBOX_OK = 0,
  FEATHER_UNIX_SANDBOX_INVALID_ARG = 1,
  FEATHER_UNIX_SANDBOX_PIPE = 2,
  FEATHER_UNIX_SANDBOX_TOKEN = 3,
  FEATHER_UNIX_SANDBOX_JOB = 4,
  FEATHER_UNIX_SANDBOX_ATTRIBUTES = 5,
  FEATHER_UNIX_SANDBOX_SPAWN = 6,
  FEATHER_UNIX_SANDBOX_ASSIGN_JOB = 7,
  FEATHER_UNIX_SANDBOX_RESUME = 8,
  FEATHER_UNIX_SANDBOX_MEMORY = 9,
  FEATHER_UNIX_SANDBOX_WAIT = 10,
  FEATHER_UNIX_SANDBOX_KILL = 11,
  FEATHER_UNIX_SANDBOX_APP_CONTAINER = 12,
  FEATHER_UNIX_SANDBOX_DESKTOP = 13,
  FEATHER_UNIX_SANDBOX_SHM = 14,
};

// IPC status codes matching `native/feather_sandbox.h`.
enum FeatherUnixIpcStatus {
  FEATHER_UNIX_IPC_OK = 0,
  FEATHER_UNIX_IPC_EOF = 1,
  FEATHER_UNIX_IPC_PARTIAL_EOF = 2,
  FEATHER_UNIX_IPC_IO_ERROR = 3,
  FEATHER_UNIX_IPC_INVALID_HANDLE = 4,
};

// Shared-memory status codes matching `native/feather_sandbox.h`.
enum FeatherUnixShmStatus {
  FEATHER_UNIX_SHM_OK = 0,
  FEATHER_UNIX_SHM_INVALID_ARG = 1,
  FEATHER_UNIX_SHM_INVALID_HANDLE = 2,
  FEATHER_UNIX_SHM_CREATE_FAILED = 3,
  FEATHER_UNIX_SHM_MAP_FAILED = 4,
  FEATHER_UNIX_SHM_SIZE_MISMATCH = 5,
  FEATHER_UNIX_SHM_DUPLICATE_FAILED = 6,
};

#define FEATHER_UNIX_MAX_SHM_BYTES (64u * 1024u * 1024u)
#define FEATHER_UNIX_MAX_EXTRA_HANDLES 32
#define FEATHER_UNIX_MAX_EXTRA_ENV 64

typedef struct FeatherUnixPolicy {
  uint8_t prohibit_dynamic_code;
  uint8_t block_child_processes;
  uint8_t low_integrity_restricted_token;
  uint8_t strict_handle_checks;
  uint8_t disable_extension_points;
  uint8_t block_non_microsoft_binaries;
  uint8_t has_job_memory_limit;
  uint8_t app_container;
  uint8_t less_privileged_app_container;
  uint8_t alternate_desktop;
  uint8_t win32k_lockdown;
  uint8_t image_load_restrictions;
  uint8_t disable_non_system_fonts;
  uint8_t control_flow_guard;
  uint8_t cet_shadow_stacks;
  uint8_t aslr_and_heap_hardening;
  size_t job_memory_limit_bytes;
} FeatherUnixPolicy;

typedef struct FeatherUnixExtraHandle {
  int source_fd;
  uint8_t read_only;
  uint8_t reserved[3];
  size_t byte_size;
  const char* handle_env;
  const char* size_env;
} FeatherUnixExtraHandle;

typedef struct FeatherUnixEnvPair {
  const char* key;
  const char* value;
} FeatherUnixEnvPair;

typedef struct FeatherUnixSpawnOptions {
  const FeatherUnixExtraHandle* extra_handles;
  size_t extra_handle_count;
  const FeatherUnixEnvPair* extra_env;
  size_t extra_env_count;
} FeatherUnixSpawnOptions;

typedef struct FeatherUnixShmMapping {
  int fd;
  uint8_t read_only;
  uint8_t reserved[3];
  void* view;
  size_t size;
} FeatherUnixShmMapping;

typedef struct FeatherUnixSpawnResult {
  uint32_t stage;
  uint32_t error;
  uint32_t pid;
  int ipc_read_fd;
  int ipc_write_fd;
  uint32_t inherited_handle_count;
  void* process;
  uint64_t inherited_handles[FEATHER_UNIX_MAX_EXTRA_HANDLES];
} FeatherUnixSpawnResult;

typedef struct FeatherUnixProcessMemory {
  size_t private_bytes;
  size_t peak_private_bytes;
  size_t working_set_bytes;
  size_t peak_working_set_bytes;
} FeatherUnixProcessMemory;

typedef struct FeatherUnixSecurityProbe {
  uint8_t acg_policy_enabled;
  uint8_t acg_rwx_blocked;
  uint8_t in_job;
  uint8_t child_process_restricted;
  uint8_t strict_handle_checks;
  uint8_t extension_points_disabled;
  uint8_t is_app_container;
  uint8_t win32k_disabled;
  uint32_t acg_error_code;
  uint32_t integrity_rid;
  uint32_t enabled_group_count;
  uint32_t privilege_count;
} FeatherUnixSecurityProbe;

int feather_sandbox_unix_spawn_ex(const char* exe_path,
                                  const char* const* argv,
                                  size_t argc,
                                  const FeatherUnixPolicy* policy,
                                  const FeatherUnixSpawnOptions* options,
                                  FeatherUnixSpawnResult* out);

void feather_sandbox_unix_process_destroy(void* process);
int feather_sandbox_unix_process_wait(void* process,
                                      uint32_t timeout_ms,
                                      uint32_t* out_exit_code,
                                      uint32_t* out_error);
int feather_sandbox_unix_process_kill(void* process, uint32_t* out_error);
int feather_sandbox_unix_process_memory(void* process, FeatherUnixProcessMemory* out);
int feather_sandbox_unix_pid_is_alive(uint32_t pid);

void feather_sandbox_unix_probe_current(FeatherUnixSecurityProbe* out);
int feather_sandbox_unix_try_virtual_alloc_rwx(uint32_t* out_error);
int feather_sandbox_unix_try_virtual_protect_rx(uint32_t* out_error);
int feather_sandbox_unix_try_spawn_child(const char* exe_path,
                                         const char* const* argv,
                                         size_t argc,
                                         uint32_t* out_error);
int feather_sandbox_unix_try_open_process(uint32_t pid, uint32_t* out_error);

int feather_sandbox_unix_pipe_pair(int* a_read,
                                   int* a_write,
                                   int* b_read,
                                   int* b_write,
                                   uint32_t* out_error);
int feather_sandbox_unix_validate_pipe_fd(int fd, uint32_t* out_error);
int feather_sandbox_unix_pipe_read_exact(int fd,
                                         uint8_t* buf,
                                         size_t len,
                                         uint32_t* out_error);
int feather_sandbox_unix_pipe_write_exact(int fd,
                                          const uint8_t* buf,
                                          size_t len,
                                          uint32_t* out_error);
void feather_sandbox_unix_fd_close(int fd);

int feather_sandbox_unix_shm_create(size_t size,
                                    FeatherUnixShmMapping* out,
                                    uint32_t* out_error);
int feather_sandbox_unix_shm_open_inherited(int fd,
                                            size_t size,
                                            uint8_t read_only,
                                            FeatherUnixShmMapping* out,
                                            uint32_t* out_error);
int feather_sandbox_unix_shm_duplicate(int source_fd,
                                       size_t size,
                                       uint8_t read_only,
                                       FeatherUnixShmMapping* out,
                                       uint32_t* out_error);
int feather_sandbox_unix_shm_duplicate_raw(int source_fd,
                                           uint8_t read_only,
                                           int* out_fd,
                                           uint32_t* out_error);
void feather_sandbox_unix_shm_close(void* view, size_t size, int fd);
int feather_sandbox_unix_current_fd_count(uint32_t* out_count);

#ifdef __cplusplus
}
#endif
