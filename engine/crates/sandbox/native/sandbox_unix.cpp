// Native Unix (Linux + macOS) implementation of the Feather content-process
// sandbox, framed anonymous pipe IPC, and brokered shared memory.

#include "feather_sandbox_unix.h"

#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <signal.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#include <algorithm>
#include <atomic>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <mutex>
#include <string>
#include <unordered_map>
#include <vector>

#if defined(__linux__)
#include <linux/audit.h>
#include <linux/filter.h>
#include <linux/seccomp.h>
#include <sched.h>
#include <sys/prctl.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#endif

#if defined(__APPLE__)
#include <libproc.h>
#include <mach/mach.h>
extern "C" {
int sandbox_init(const char* profile, uint64_t flags, char** errorbuf);
void sandbox_free_error(char* errorbuf);
int sandbox_check(pid_t pid, const char* operation, int type, ...);
}
#endif

namespace {

constexpr uint32_t kSecurityMandatoryLowRid = 0x1000;
constexpr uint32_t kSecurityMandatoryMediumRid = 0x2000;

void ignore_sigpipe_once() {
  static std::once_flag once;
  std::call_once(once, []() { ::signal(SIGPIPE, SIG_IGN); });
}

// Ensures an open fd is >= 3 (never colliding with stdin/stdout/stderr or 0)
// and has FD_CLOEXEC set.
int ensure_fd_ge3_cloexec(int fd) {
  if (fd < 0) return -1;
  if (fd < 3) {
    int moved = ::fcntl(fd, F_DUPFD_CLOEXEC, 3);
    int saved = errno;
    ::close(fd);
    errno = saved;
    return moved;
  }
  int flags = ::fcntl(fd, F_GETFD);
  if (flags >= 0 && (flags & FD_CLOEXEC) == 0) {
    ::fcntl(fd, F_SETFD, flags | FD_CLOEXEC);
  }
  return fd;
}

int create_pipe_cloexec(int fds[2]) {
#if defined(__linux__)
  if (::pipe2(fds, O_CLOEXEC) != 0) {
    return -1;
  }
#else
  if (::pipe(fds) != 0) {
    return -1;
  }
#endif
  int r = ensure_fd_ge3_cloexec(fds[0]);
  if (r < 0) {
    int saved = errno;
    ::close(fds[1]);
    errno = saved;
    return -1;
  }
  int w = ensure_fd_ge3_cloexec(fds[1]);
  if (w < 0) {
    int saved = errno;
    ::close(r);
    errno = saved;
    return -1;
  }
  fds[0] = r;
  fds[1] = w;
  return 0;
}

#if defined(__APPLE__)
// On macOS, unlinked temp files cannot be reopened by path to downgrade to
// O_RDONLY, so we open a companion O_RDONLY fd before unlink() and track
// `rw_fd -> ro_fd` while `rw_fd` is alive.
struct MacShmRoRegistry {
  std::mutex mu;
  std::unordered_map<int, int> rw_to_ro;

  void insert(int rw_fd, int ro_fd) {
    std::lock_guard<std::mutex> lock(mu);
    auto it = rw_to_ro.find(rw_fd);
    if (it != rw_to_ro.end()) {
      ::close(it->second);
    }
    rw_to_ro[rw_fd] = ro_fd;
  }

  int lookup(int rw_fd) {
    std::lock_guard<std::mutex> lock(mu);
    auto it = rw_to_ro.find(rw_fd);
    return (it == rw_to_ro.end()) ? -1 : it->second;
  }

  void erase_and_close(int rw_fd) {
    int ro_fd = -1;
    {
      std::lock_guard<std::mutex> lock(mu);
      auto it = rw_to_ro.find(rw_fd);
      if (it != rw_to_ro.end()) {
        ro_fd = it->second;
        rw_to_ro.erase(it);
      }
    }
    if (ro_fd >= 0) {
      ::close(ro_fd);
    }
  }
};

MacShmRoRegistry& mac_shm_registry() {
  static MacShmRoRegistry registry;
  return registry;
}
#endif

int duplicate_shm_fd(int source_fd, uint8_t read_only, uint32_t* out_error) {
  if (source_fd < 0) {
    if (out_error) *out_error = EBADF;
    return -1;
  }
  int accmode = ::fcntl(source_fd, F_GETFL);
  if (accmode < 0) {
    if (out_error) *out_error = static_cast<uint32_t>(errno);
    return -1;
  }
  if (!read_only && (accmode & O_ACCMODE) == O_RDONLY) {
    if (out_error) *out_error = EACCES;
    return -1;
  }

  if (read_only) {
#if defined(__linux__)
    char proc_path[64];
    std::snprintf(proc_path, sizeof(proc_path), "/proc/self/fd/%d", source_fd);
    int ro_fd = ::open(proc_path, O_RDONLY | O_CLOEXEC);
    if (ro_fd < 0) {
      if (out_error) *out_error = static_cast<uint32_t>(errno);
      return -1;
    }
    ro_fd = ensure_fd_ge3_cloexec(ro_fd);
    if (ro_fd < 0 && out_error) {
      *out_error = static_cast<uint32_t>(errno);
    }
    return ro_fd;
#elif defined(__APPLE__)
    if ((accmode & O_ACCMODE) == O_RDONLY) {
      int dup_fd = ::fcntl(source_fd, F_DUPFD_CLOEXEC, 3);
      if (dup_fd < 0 && out_error) *out_error = static_cast<uint32_t>(errno);
      return dup_fd;
    }
    int paired_ro = mac_shm_registry().lookup(source_fd);
    if (paired_ro < 0) {
      if (out_error) *out_error = EBADF;
      return -1;
    }
    int dup_fd = ::fcntl(paired_ro, F_DUPFD_CLOEXEC, 3);
    if (dup_fd < 0 && out_error) *out_error = static_cast<uint32_t>(errno);
    return dup_fd;
#else
    int dup_fd = ::fcntl(source_fd, F_DUPFD_CLOEXEC, 3);
    if (dup_fd < 0 && out_error) *out_error = static_cast<uint32_t>(errno);
    return dup_fd;
#endif
  }

  int dup_fd = ::fcntl(source_fd, F_DUPFD_CLOEXEC, 3);
  if (dup_fd < 0) {
    if (out_error) *out_error = static_cast<uint32_t>(errno);
    return -1;
  }
  return dup_fd;
}

int validate_and_map_shm_fd(int fd,
                            size_t size,
                            uint8_t read_only,
                            bool set_cloexec,
                            FeatherUnixShmMapping* out,
                            uint32_t* out_error) {
  if (!out || size == 0 || size > FEATHER_UNIX_MAX_SHM_BYTES) {
    if (out_error) *out_error = EINVAL;
    return FEATHER_UNIX_SHM_INVALID_ARG;
  }
  if (fd < 0) {
    if (out_error) *out_error = EBADF;
    return FEATHER_UNIX_SHM_INVALID_HANDLE;
  }

  struct stat st;
  if (::fstat(fd, &st) != 0) {
    if (out_error) *out_error = static_cast<uint32_t>(errno);
    return FEATHER_UNIX_SHM_INVALID_HANDLE;
  }
  if (!S_ISREG(st.st_mode)) {
    if (out_error) *out_error = EBADF;
    return FEATHER_UNIX_SHM_INVALID_HANDLE;
  }
  if (st.st_size < 0 || static_cast<uint64_t>(st.st_size) < static_cast<uint64_t>(size)) {
    if (out_error) *out_error = EINVAL;
    return FEATHER_UNIX_SHM_SIZE_MISMATCH;
  }

  int prot = read_only ? PROT_READ : (PROT_READ | PROT_WRITE);
  void* view = ::mmap(nullptr, size, prot, MAP_SHARED, fd, 0);
  if (view == MAP_FAILED) {
    if (out_error) *out_error = static_cast<uint32_t>(errno);
    return FEATHER_UNIX_SHM_MAP_FAILED;
  }

  if (set_cloexec) {
    int flags = ::fcntl(fd, F_GETFD);
    if (flags >= 0) {
      ::fcntl(fd, F_SETFD, flags | FD_CLOEXEC);
    }
  }

  out->fd = fd;
  out->read_only = read_only ? 1 : 0;
  out->view = view;
  out->size = size;
  return FEATHER_UNIX_SHM_OK;
}

#if defined(__linux__)

constexpr uint32_t kArgLoOffset(size_t arg_idx) {
#if __BYTE_ORDER__ == __ORDER_BIG_ENDIAN__
  return static_cast<uint32_t>(offsetof(struct seccomp_data, args) + arg_idx * sizeof(uint64_t) +
                               sizeof(uint32_t));
#else
  return static_cast<uint32_t>(offsetof(struct seccomp_data, args) + arg_idx * sizeof(uint64_t));
#endif
}

struct BpfBuilder {
  std::vector<struct sock_filter> insns;

  void emit(uint16_t code, uint8_t jt, uint8_t jf, uint32_t k) {
    struct sock_filter f;
    f.code = code;
    f.jt = jt;
    f.jf = jf;
    f.k = k;
    insns.push_back(f);
  }

  void stmt(uint16_t code, uint32_t k) { emit(code, 0, 0, k); }

  void deny_syscall(uint32_t nr, uint32_t errno_val) {
    emit(BPF_JMP | BPF_JEQ | BPF_K, 0, 1, nr);
    stmt(BPF_RET | BPF_K, SECCOMP_RET_ERRNO | (errno_val & SECCOMP_RET_DATA));
  }

  void deny_syscall_if_mask_all(uint32_t nr, size_t arg_idx, uint32_t mask, uint32_t errno_val) {
    emit(BPF_JMP | BPF_JEQ | BPF_K, 0, 5, nr);
    stmt(BPF_LD | BPF_W | BPF_ABS, kArgLoOffset(arg_idx));
    stmt(BPF_ALU | BPF_AND | BPF_K, mask);
    emit(BPF_JMP | BPF_JEQ | BPF_K, 0, 1, mask);
    stmt(BPF_RET | BPF_K, SECCOMP_RET_ERRNO | (errno_val & SECCOMP_RET_DATA));
    stmt(BPF_LD | BPF_W | BPF_ABS, static_cast<uint32_t>(offsetof(struct seccomp_data, nr)));
  }

  void deny_syscall_if_mask_any(uint32_t nr, size_t arg_idx, uint32_t mask, uint32_t errno_val) {
    emit(BPF_JMP | BPF_JEQ | BPF_K, 0, 4, nr);
    stmt(BPF_LD | BPF_W | BPF_ABS, kArgLoOffset(arg_idx));
    emit(BPF_JMP | BPF_JSET | BPF_K, 0, 1, mask);
    stmt(BPF_RET | BPF_K, SECCOMP_RET_ERRNO | (errno_val & SECCOMP_RET_DATA));
    stmt(BPF_LD | BPF_W | BPF_ABS, static_cast<uint32_t>(offsetof(struct seccomp_data, nr)));
  }

  void deny_syscall_if_mask_none(uint32_t nr, size_t arg_idx, uint32_t mask, uint32_t errno_val) {
    emit(BPF_JMP | BPF_JEQ | BPF_K, 0, 4, nr);
    stmt(BPF_LD | BPF_W | BPF_ABS, kArgLoOffset(arg_idx));
    emit(BPF_JMP | BPF_JSET | BPF_K, 1, 0, mask);
    stmt(BPF_RET | BPF_K, SECCOMP_RET_ERRNO | (errno_val & SECCOMP_RET_DATA));
    stmt(BPF_LD | BPF_W | BPF_ABS, static_cast<uint32_t>(offsetof(struct seccomp_data, nr)));
  }

  void deny_syscall_if_arg_eq(uint32_t nr, size_t arg_idx, uint32_t val, uint32_t errno_val) {
    emit(BPF_JMP | BPF_JEQ | BPF_K, 0, 4, nr);
    stmt(BPF_LD | BPF_W | BPF_ABS, kArgLoOffset(arg_idx));
    emit(BPF_JMP | BPF_JEQ | BPF_K, 0, 1, val);
    stmt(BPF_RET | BPF_K, SECCOMP_RET_ERRNO | (errno_val & SECCOMP_RET_DATA));
    stmt(BPF_LD | BPF_W | BPF_ABS, static_cast<uint32_t>(offsetof(struct seccomp_data, nr)));
  }
};

std::vector<struct sock_filter> build_linux_seccomp_filter(const FeatherUnixPolicy& policy) {
  std::vector<struct sock_filter> empty;
  if (!policy.prohibit_dynamic_code && !policy.block_child_processes &&
      !policy.low_integrity_restricted_token && !policy.app_container) {
    return empty;
  }

#if defined(__x86_64__)
  constexpr uint32_t kAuditArch = AUDIT_ARCH_X86_64;
#elif defined(__aarch64__)
  constexpr uint32_t kAuditArch = AUDIT_ARCH_AARCH64;
#else
  return empty;
#endif

  BpfBuilder bpf;
  // Verify architecture matches our syscall numbers.
  bpf.stmt(BPF_LD | BPF_W | BPF_ABS, static_cast<uint32_t>(offsetof(struct seccomp_data, arch)));
  bpf.emit(BPF_JMP | BPF_JEQ | BPF_K, 1, 0, kAuditArch);
  bpf.stmt(BPF_RET | BPF_K, SECCOMP_RET_KILL_PROCESS);

  // Load syscall number into accumulator.
  bpf.stmt(BPF_LD | BPF_W | BPF_ABS, static_cast<uint32_t>(offsetof(struct seccomp_data, nr)));

  // Kernel ACG / W^X: prohibit RWX mmap and executable mprotect promotion.
  if (policy.prohibit_dynamic_code) {
#ifdef __NR_mmap
    bpf.deny_syscall_if_mask_all(__NR_mmap, 2, PROT_WRITE | PROT_EXEC, EPERM);
#endif
#ifdef __NR_mprotect
    bpf.deny_syscall_if_mask_any(__NR_mprotect, 2, PROT_EXEC, EPERM);
#endif
#ifdef __NR_pkey_mprotect
    bpf.deny_syscall_if_mask_any(__NR_pkey_mprotect, 2, PROT_EXEC, EPERM);
#endif
  }

  // Network & cross-process isolation (AppContainer equivalent).
  if (policy.app_container) {
#ifdef __NR_socket
    bpf.deny_syscall_if_arg_eq(__NR_socket, 0, AF_INET, EACCES);
    bpf.deny_syscall_if_arg_eq(__NR_socket, 0, AF_INET6, EACCES);
#endif
#ifdef __NR_ptrace
    bpf.deny_syscall(__NR_ptrace, EACCES);
#endif
#ifdef __NR_process_vm_readv
    bpf.deny_syscall(__NR_process_vm_readv, EACCES);
#endif
#ifdef __NR_process_vm_writev
    bpf.deny_syscall(__NR_process_vm_writev, EACCES);
#endif
  }

  // Child-process creation blocking (allows threads via CLONE_THREAD).
  if (policy.block_child_processes) {
#ifdef __NR_fork
    bpf.deny_syscall(__NR_fork, EPERM);
#endif
#ifdef __NR_vfork
    bpf.deny_syscall(__NR_vfork, EPERM);
#endif
#ifdef __NR_clone3
    // Force glibc fallback to clone() so CLONE_THREAD is checked.
    bpf.deny_syscall(__NR_clone3, ENOSYS);
#endif
#ifdef __NR_clone
    bpf.deny_syscall_if_mask_none(__NR_clone, 0, CLONE_THREAD, EPERM);
#endif
  }

  // Filesystem write lockdown (Low-IL write-up prevention equivalent).
  if (policy.low_integrity_restricted_token) {
    constexpr uint32_t kWriteFlags = O_WRONLY | O_RDWR | O_CREAT | O_TRUNC;
#ifdef __NR_openat
    bpf.deny_syscall_if_mask_any(__NR_openat, 2, kWriteFlags, EACCES);
#endif
#ifdef __NR_open
    bpf.deny_syscall_if_mask_any(__NR_open, 1, kWriteFlags, EACCES);
#endif
#ifdef __NR_creat
    bpf.deny_syscall(__NR_creat, EACCES);
#endif
#ifdef __NR_openat2
    bpf.deny_syscall(__NR_openat2, ENOSYS);
#endif
#ifdef __NR_unlink
    bpf.deny_syscall(__NR_unlink, EACCES);
#endif
#ifdef __NR_unlinkat
    bpf.deny_syscall(__NR_unlinkat, EACCES);
#endif
#ifdef __NR_rmdir
    bpf.deny_syscall(__NR_rmdir, EACCES);
#endif
#ifdef __NR_mkdir
    bpf.deny_syscall(__NR_mkdir, EACCES);
#endif
#ifdef __NR_mkdirat
    bpf.deny_syscall(__NR_mkdirat, EACCES);
#endif
#ifdef __NR_rename
    bpf.deny_syscall(__NR_rename, EACCES);
#endif
#ifdef __NR_renameat
    bpf.deny_syscall(__NR_renameat, EACCES);
#endif
#ifdef __NR_renameat2
    bpf.deny_syscall(__NR_renameat2, EACCES);
#endif
#ifdef __NR_chmod
    bpf.deny_syscall(__NR_chmod, EACCES);
#endif
#ifdef __NR_fchmodat
    bpf.deny_syscall(__NR_fchmodat, EACCES);
#endif
#ifdef __NR_truncate
    bpf.deny_syscall(__NR_truncate, EACCES);
#endif
#ifdef __NR_symlink
    bpf.deny_syscall(__NR_symlink, EACCES);
#endif
#ifdef __NR_symlinkat
    bpf.deny_syscall(__NR_symlinkat, EACCES);
#endif
#ifdef __NR_link
    bpf.deny_syscall(__NR_link, EACCES);
#endif
#ifdef __NR_linkat
    bpf.deny_syscall(__NR_linkat, EACCES);
#endif
  }

  bpf.stmt(BPF_RET | BPF_K, SECCOMP_RET_ALLOW);
  return bpf.insns;
}

bool read_proc_status_uint(const char* path, const char* key, uint64_t* out) {
  FILE* f = std::fopen(path, "r");
  if (!f) return false;
  char line[256];
  size_t key_len = std::strlen(key);
  bool found = false;
  while (std::fgets(line, sizeof(line), f)) {
    if (std::strncmp(line, key, key_len) == 0) {
      char* p = line + key_len;
      while (*p == ' ' || *p == '\t') ++p;
      char* end = nullptr;
      unsigned long long val = std::strtoull(p, &end, 10);
      if (end != p) {
        *out = static_cast<uint64_t>(val);
        found = true;
      }
      break;
    }
  }
  std::fclose(f);
  return found;
}

bool read_proc_status_hex(const char* path, const char* key, uint64_t* out) {
  FILE* f = std::fopen(path, "r");
  if (!f) return false;
  char line[256];
  size_t key_len = std::strlen(key);
  bool found = false;
  while (std::fgets(line, sizeof(line), f)) {
    if (std::strncmp(line, key, key_len) == 0) {
      char* p = line + key_len;
      while (*p == ' ' || *p == '\t') ++p;
      char* end = nullptr;
      unsigned long long val = std::strtoull(p, &end, 16);
      if (end != p) {
        *out = static_cast<uint64_t>(val);
        found = true;
      }
      break;
    }
  }
  std::fclose(f);
  return found;
}

bool is_linux_zombie(uint32_t pid) {
  char path[64];
  std::snprintf(path, sizeof(path), "/proc/%u/stat", pid);
  FILE* f = std::fopen(path, "r");
  if (!f) return false;
  char buf[512];
  size_t n = std::fread(buf, 1, sizeof(buf) - 1, f);
  std::fclose(f);
  buf[n] = '\0';
  const char* rparen = std::strrchr(buf, ')');
  if (!rparen) return false;
  const char* p = rparen + 1;
  while (*p == ' ') ++p;
  return *p == 'Z' || *p == 'X';
}

#endif  // __linux__

#if defined(__APPLE__)
std::string build_macos_seatbelt_profile(const FeatherUnixPolicy& policy) {
  if (!policy.app_container && !policy.low_integrity_restricted_token &&
      !policy.block_child_processes) {
    return std::string();
  }
  std::string sbpl = "(version 1)\n(allow default)\n";
  if (policy.app_container) {
    sbpl += "(deny network*)\n";
    sbpl += "(deny signal (target others))\n";
    sbpl += "(deny process-info*)\n";
    sbpl += "(allow process-info* (target self))\n";
  }
  if (policy.low_integrity_restricted_token) {
    sbpl += "(deny file-write*)\n";
  }
  if (policy.block_child_processes) {
    sbpl += "(deny process-fork)\n";
  }
  return sbpl;
}
#endif

struct FeatherUnixProcess {
  pid_t pid;
  bool exited;
  uint32_t exit_code;
};

uint32_t decode_wait_status(int status) {
  if (WIFEXITED(status)) {
    return static_cast<uint32_t>(WEXITSTATUS(status));
  }
  if (WIFSIGNALED(status)) {
    return static_cast<uint32_t>(128 + WTERMSIG(status));
  }
  return 1;
}

// Safe minimal environment keys preserved from the parent so dynamic linking,
// locale, and system font lookup work inside the sandboxed child without
// leaking user credentials or secrets.
constexpr const char* kSafeInheritedEnvKeys[] = {
    "PATH",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "LD_LIBRARY_PATH",
    "DYLD_LIBRARY_PATH",
    "DYLD_FALLBACK_LIBRARY_PATH",
    "FONTCONFIG_FILE",
    "FONTCONFIG_PATH",
    "XDG_DATA_DIRS",
    "RUST_BACKTRACE",
    "TMPDIR",
};

bool env_key_present(const std::vector<std::string>& entries, const char* key) {
  size_t klen = std::strlen(key);
  for (const auto& entry : entries) {
    if (entry.size() > klen && entry[klen] == '=' &&
        std::strncmp(entry.c_str(), key, klen) == 0) {
      return true;
    }
  }
  return false;
}

// Async-signal-safe write of `(stage, err)` to `err_fd` followed by `_exit`.
[[noreturn]] void child_fail(int err_fd, uint32_t stage, uint32_t err) {
  uint32_t packet[2] = {stage, err};
  const uint8_t* ptr = reinterpret_cast<const uint8_t*>(packet);
  size_t remaining = sizeof(packet);
  while (remaining > 0) {
    ssize_t n = ::write(err_fd, ptr, remaining);
    if (n < 0) {
      if (errno == EINTR) continue;
      break;
    }
    if (n == 0) break;
    ptr += n;
    remaining -= static_cast<size_t>(n);
  }
  ::_exit(127);
}

// Async-signal-safe close of all fds in inclusive range `[first_fd, last_fd]`.
void close_fds_range(int first_fd, int last_fd) {
  if (first_fd > last_fd) return;
#if defined(__linux__) && defined(SYS_close_range)
  if (::syscall(SYS_close_range, static_cast<unsigned int>(first_fd),
                static_cast<unsigned int>(last_fd), 0U) == 0) {
    return;
  }
#endif
  for (int fd = first_fd; fd <= last_fd; ++fd) {
    ::close(fd);
  }
}

// Async-signal-safe close of all fds >= `first_close`.
void close_fds_from(int first_close) {
#if defined(__linux__) && defined(SYS_close_range)
  if (::syscall(SYS_close_range, static_cast<unsigned int>(first_close), ~0U, 0U) == 0) {
    return;
  }
#endif
  long max_fd = ::sysconf(_SC_OPEN_MAX);
  if (max_fd < 0 || max_fd > 4096) {
    max_fd = 4096;
  }
  for (int fd = first_close; fd < static_cast<int>(max_fd); ++fd) {
    ::close(fd);
  }
}

uint64_t monotonic_ms() {
  struct timespec ts;
  if (::clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
    return 0;
  }
  return static_cast<uint64_t>(ts.tv_sec) * 1000ULL +
         static_cast<uint64_t>(ts.tv_nsec) / 1000000ULL;
}

}  // namespace

extern "C" {

int feather_sandbox_unix_spawn_ex(const char* exe_path,
                                  const char* const* argv,
                                  size_t argc,
                                  const FeatherUnixPolicy* policy,
                                  const FeatherUnixSpawnOptions* options,
                                  FeatherUnixSpawnResult* out) {
  ignore_sigpipe_once();

  if (!exe_path || exe_path[0] == '\0' || !policy || !out) {
    if (out) {
      out->stage = FEATHER_UNIX_SANDBOX_INVALID_ARG;
      out->error = EINVAL;
    }
    return 0;
  }

  std::memset(out, 0, sizeof(*out));
  out->ipc_read_fd = -1;
  out->ipc_write_fd = -1;

  size_t extra_handle_count = options ? options->extra_handle_count : 0;
  size_t extra_env_count = options ? options->extra_env_count : 0;
  if (extra_handle_count > FEATHER_UNIX_MAX_EXTRA_HANDLES ||
      extra_env_count > FEATHER_UNIX_MAX_EXTRA_ENV) {
    out->stage = FEATHER_UNIX_SANDBOX_INVALID_ARG;
    out->error = EINVAL;
    return 0;
  }

  // 1. Create IPC pipes and internal exec-error pipe in parent.
  int p2c[2] = {-1, -1};
  int c2p[2] = {-1, -1};
  int err_pipe[2] = {-1, -1};

  auto close_temp_fds = [&](std::vector<int>& extra_fds) {
    for (int fd : extra_fds) {
      if (fd >= 0) ::close(fd);
    }
    extra_fds.clear();
    for (int fd : {p2c[0], p2c[1], c2p[0], c2p[1], err_pipe[0], err_pipe[1]}) {
      if (fd >= 0) ::close(fd);
    }
  };

  std::vector<int> duped_shm_fds;
  if (create_pipe_cloexec(p2c) != 0 || create_pipe_cloexec(c2p) != 0 ||
      create_pipe_cloexec(err_pipe) != 0) {
    out->stage = FEATHER_UNIX_SANDBOX_PIPE;
    out->error = static_cast<uint32_t>(errno);
    close_temp_fds(duped_shm_fds);
    return 0;
  }

  // 2. Duplicate extra shared-memory handles with least-privilege access in parent.
  duped_shm_fds.reserve(extra_handle_count);
  for (size_t i = 0; i < extra_handle_count; ++i) {
    uint32_t dup_err = 0;
    int dup_fd = duplicate_shm_fd(options->extra_handles[i].source_fd,
                                  options->extra_handles[i].read_only, &dup_err);
    if (dup_fd < 0) {
      out->stage = FEATHER_UNIX_SANDBOX_SHM;
      out->error = dup_err ? dup_err : EBADF;
      close_temp_fds(duped_shm_fds);
      return 0;
    }
    duped_shm_fds.push_back(dup_fd);
  }

  // Child fd assignments (high fixed base so parent's low unlisted fds like
  // 3..99 never collide numerically with inherited slots in the child):
  //   100             -> child IPC read (from p2c[0])
  //   101             -> child IPC write (from c2p[1])
  //   102 .. 102+N-1  -> inherited SHM handles
  //   102+N           -> err_pipe[1] (with FD_CLOEXEC kept!)
  const int child_fd_base = 100;
  const int child_ipc_read_target = child_fd_base;
  const int child_ipc_write_target = child_fd_base + 1;
  const int child_shm_base = child_fd_base + 2;
  const int child_err_target = child_shm_base + static_cast<int>(extra_handle_count);
  const int first_close_fd = child_err_target + 1;

  // 3. Build argv and envp arrays completely in the parent before fork().
  std::vector<std::string> argv_storage;
  argv_storage.reserve(argc + 1);
  argv_storage.emplace_back(exe_path);
  for (size_t i = 0; i < argc; ++i) {
    argv_storage.emplace_back(argv[i] ? argv[i] : "");
  }
  std::vector<char*> child_argv;
  child_argv.reserve(argv_storage.size() + 1);
  for (auto& s : argv_storage) {
    child_argv.push_back(s.data());
  }
  child_argv.push_back(nullptr);

  std::vector<std::string> env_storage;
  env_storage.reserve(extra_env_count + extra_handle_count * 2 + 16);
  env_storage.push_back("FEATHER_SANDBOX_IPC_READ=" + std::to_string(child_ipc_read_target));
  env_storage.push_back("FEATHER_SANDBOX_IPC_WRITE=" + std::to_string(child_ipc_write_target));

  for (size_t i = 0; i < extra_handle_count; ++i) {
    int target_fd = child_shm_base + static_cast<int>(i);
    out->inherited_handles[i] = static_cast<uint64_t>(target_fd);
    const auto& spec = options->extra_handles[i];
    if (spec.handle_env && spec.handle_env[0] != '\0') {
      env_storage.push_back(std::string(spec.handle_env) + "=" + std::to_string(target_fd));
    }
    if (spec.size_env && spec.size_env[0] != '\0') {
      env_storage.push_back(std::string(spec.size_env) + "=" + std::to_string(spec.byte_size));
    }
  }
  out->inherited_handle_count = static_cast<uint32_t>(extra_handle_count);

  for (size_t i = 0; i < extra_env_count; ++i) {
    const auto& pair = options->extra_env[i];
    if (pair.key && pair.value) {
      env_storage.push_back(std::string(pair.key) + "=" + std::string(pair.value));
    }
  }

  for (const char* key : kSafeInheritedEnvKeys) {
    if (!env_key_present(env_storage, key)) {
      if (const char* val = std::getenv(key)) {
        env_storage.push_back(std::string(key) + "=" + std::string(val));
      }
    }
  }

  std::vector<char*> child_envp;
  child_envp.reserve(env_storage.size() + 1);
  for (auto& s : env_storage) {
    child_envp.push_back(s.data());
  }
  child_envp.push_back(nullptr);

  // Build fd-move table in parent: total entries = 2 (IPC) + extra_handle_count + 1 (err_pipe).
  struct FdSlot {
    int src;
    int dst;
    bool cloexec;
  };
  std::vector<FdSlot> fd_slots;
  fd_slots.reserve(extra_handle_count + 3);
  fd_slots.push_back({p2c[0], child_ipc_read_target, false});
  fd_slots.push_back({c2p[1], child_ipc_write_target, false});
  for (size_t i = 0; i < extra_handle_count; ++i) {
    fd_slots.push_back({duped_shm_fds[i], child_shm_base + static_cast<int>(i), false});
  }
  fd_slots.push_back({err_pipe[1], child_err_target, true});

#if defined(__linux__)
  std::vector<struct sock_filter> seccomp_insns = build_linux_seccomp_filter(*policy);
#endif
#if defined(__APPLE__)
  std::string mac_profile = build_macos_seatbelt_profile(*policy);
#endif

  pid_t parent_pid = ::getpid();
  pid_t pid = ::fork();
  if (pid < 0) {
    out->stage = FEATHER_UNIX_SANDBOX_SPAWN;
    out->error = static_cast<uint32_t>(errno);
    close_temp_fds(duped_shm_fds);
    return 0;
  }

  if (pid == 0) {
    // ================= CHILD (ASYNC-SIGNAL-SAFE ONLY) =================
#if defined(__linux__)
    // Kill-on-parent-death equivalent of Windows JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE.
    ::prctl(PR_SET_PDEATHSIG, SIGKILL, 0, 0, 0);
    if (::getppid() != parent_pid) {
      ::_exit(127);
    }
#else
    (void)parent_pid;
#endif

    // Stage 1: Relocate any source fd that falls inside `[child_fd_base .. child_err_target]`
    // to `>= first_close_fd` so `dup2` never clobbers another source fd.
    for (size_t i = 0; i < fd_slots.size(); ++i) {
      if (fd_slots[i].src >= child_fd_base && fd_slots[i].src <= child_err_target) {
        int moved = ::fcntl(fd_slots[i].src, F_DUPFD_CLOEXEC, first_close_fd);
        if (moved < 0) {
          ::_exit(127);
        }
        fd_slots[i].src = moved;
      }
    }

    // Stage 2: Move each source fd to its exact target slot.
    for (size_t i = 0; i < fd_slots.size(); ++i) {
      int dst = fd_slots[i].dst;
      if (::dup2(fd_slots[i].src, dst) < 0) {
        ::_exit(127);
      }
      if (fd_slots[i].cloexec) {
        ::fcntl(dst, F_SETFD, FD_CLOEXEC);
      } else {
        ::fcntl(dst, F_SETFD, 0);
      }
    }

    // Close all unlisted file descriptors in `[3..child_fd_base-1]` and `>= first_close_fd`.
    close_fds_range(3, child_fd_base - 1);
    close_fds_from(first_close_fd);

    // Redirect stdin to /dev/null so the child cannot read parent's stdin.
    int devnull = ::open("/dev/null", O_RDONLY);
    if (devnull >= 0) {
      if (devnull != STDIN_FILENO) {
        ::dup2(devnull, STDIN_FILENO);
        ::close(devnull);
      }
    }

    // Apply memory cap (Linux RLIMIT_DATA limits brk + private anonymous mmap
    // without breaking shared library virtual mappings or MAP_SHARED frame slots).
    if (policy->has_job_memory_limit && policy->job_memory_limit_bytes > 0) {
      struct rlimit rl;
      rl.rlim_cur = static_cast<rlim_t>(policy->job_memory_limit_bytes);
      rl.rlim_max = static_cast<rlim_t>(policy->job_memory_limit_bytes);
#if defined(__linux__)
      if (::setrlimit(RLIMIT_DATA, &rl) != 0) {
        child_fail(child_err_target, FEATHER_UNIX_SANDBOX_JOB, static_cast<uint32_t>(errno));
      }
#endif
    }

#if defined(__linux__)
    if (!seccomp_insns.empty()) {
      if (::prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0) {
        child_fail(child_err_target, FEATHER_UNIX_SANDBOX_TOKEN, static_cast<uint32_t>(errno));
      }
      struct sock_fprog prog;
      prog.len = static_cast<unsigned short>(seccomp_insns.size());
      prog.filter = seccomp_insns.data();
      if (::prctl(PR_SET_SECCOMP, SECCOMP_MODE_FILTER, &prog, 0, 0) != 0) {
        child_fail(child_err_target, FEATHER_UNIX_SANDBOX_APP_CONTAINER,
                   static_cast<uint32_t>(errno));
      }
    }
#elif defined(__APPLE__)
    if (!mac_profile.empty()) {
      char* errbuf = nullptr;
      if (::sandbox_init(mac_profile.c_str(), 0, &errbuf) != 0) {
        uint32_t e = static_cast<uint32_t>(errno ? errno : EPERM);
        if (errbuf) ::sandbox_free_error(errbuf);
        child_fail(child_err_target, FEATHER_UNIX_SANDBOX_APP_CONTAINER, e);
      }
    }
#endif

    ::execve(exe_path, child_argv.data(), child_envp.data());
    child_fail(child_err_target, FEATHER_UNIX_SANDBOX_SPAWN, static_cast<uint32_t>(errno));
  }

  // ================= PARENT =================
  // Close child-only ends and temporary duplicated SHM fds.
  ::close(p2c[0]);
  p2c[0] = -1;
  ::close(c2p[1]);
  c2p[1] = -1;
  ::close(err_pipe[1]);
  err_pipe[1] = -1;
  for (int fd : duped_shm_fds) {
    ::close(fd);
  }
  duped_shm_fds.clear();

  // Wait for execve (EOF on err_pipe) or error packet from child.
  uint32_t err_packet[2] = {0, 0};
  uint8_t* dst = reinterpret_cast<uint8_t*>(err_packet);
  size_t total = 0;
  while (total < sizeof(err_packet)) {
    ssize_t n = ::read(err_pipe[0], dst + total, sizeof(err_packet) - total);
    if (n < 0) {
      if (errno == EINTR) continue;
      break;
    }
    if (n == 0) break;
    total += static_cast<size_t>(n);
  }
  ::close(err_pipe[0]);
  err_pipe[0] = -1;

  if (total == sizeof(err_packet)) {
    // Child failed before/at execve: reap it immediately so no zombie remains.
    int status = 0;
    while (::waitpid(pid, &status, 0) < 0 && errno == EINTR) {
    }
    ::close(c2p[0]);
    ::close(p2c[1]);
    out->stage = err_packet[0];
    out->error = err_packet[1];
    return 0;
  }

  auto* proc = new (std::nothrow) FeatherUnixProcess{pid, false, 0};
  if (!proc) {
    ::kill(pid, SIGKILL);
    int status = 0;
    while (::waitpid(pid, &status, 0) < 0 && errno == EINTR) {
    }
    ::close(c2p[0]);
    ::close(p2c[1]);
    out->stage = FEATHER_UNIX_SANDBOX_MEMORY;
    out->error = ENOMEM;
    return 0;
  }

  out->stage = FEATHER_UNIX_SANDBOX_OK;
  out->error = 0;
  out->pid = static_cast<uint32_t>(pid);
  out->ipc_read_fd = c2p[0];
  out->ipc_write_fd = p2c[1];
  out->process = proc;
  return 1;
}

void feather_sandbox_unix_process_destroy(void* process) {
  auto* proc = static_cast<FeatherUnixProcess*>(process);
  if (!proc) return;
  if (!proc->exited) {
    uint32_t ignored = 0;
    feather_sandbox_unix_process_kill(proc, &ignored);
  }
  delete proc;
}

int feather_sandbox_unix_process_wait(void* process,
                                      uint32_t timeout_ms,
                                      uint32_t* out_exit_code,
                                      uint32_t* out_error) {
  auto* proc = static_cast<FeatherUnixProcess*>(process);
  if (!proc) {
    if (out_error) *out_error = EINVAL;
    return -1;
  }
  if (proc->exited) {
    if (out_exit_code) *out_exit_code = proc->exit_code;
    return 1;
  }

  uint64_t deadline = timeout_ms > 0 ? monotonic_ms() + timeout_ms : 0;
  for (;;) {
    int status = 0;
    pid_t rc = ::waitpid(proc->pid, &status, WNOHANG);
    if (rc == proc->pid) {
      proc->exited = true;
      proc->exit_code = decode_wait_status(status);
      if (out_exit_code) *out_exit_code = proc->exit_code;
      return 1;
    }
    if (rc < 0) {
      if (errno == EINTR) continue;
      if (out_error) *out_error = static_cast<uint32_t>(errno);
      return -1;
    }
    if (timeout_ms == 0 || monotonic_ms() >= deadline) {
      return 0;
    }
    ::usleep(2000);
  }
}

int feather_sandbox_unix_process_kill(void* process, uint32_t* out_error) {
  auto* proc = static_cast<FeatherUnixProcess*>(process);
  if (!proc) {
    if (out_error) *out_error = EINVAL;
    return 0;
  }
  if (proc->exited) {
    return 1;
  }
  if (::kill(proc->pid, SIGKILL) != 0 && errno != ESRCH) {
    if (out_error) *out_error = static_cast<uint32_t>(errno);
    return 0;
  }
  int status = 0;
  pid_t rc = 0;
  do {
    rc = ::waitpid(proc->pid, &status, 0);
  } while (rc < 0 && errno == EINTR);
  if (rc == proc->pid) {
    proc->exited = true;
    proc->exit_code = decode_wait_status(status);
    return 1;
  }
  if (errno == ECHILD) {
    proc->exited = true;
    proc->exit_code = 137;
    return 1;
  }
  if (out_error) *out_error = static_cast<uint32_t>(errno);
  return 0;
}

int feather_sandbox_unix_process_memory(void* process, FeatherUnixProcessMemory* out) {
  auto* proc = static_cast<FeatherUnixProcess*>(process);
  if (!proc || !out || proc->exited) return 0;
  std::memset(out, 0, sizeof(*out));

#if defined(__linux__)
  char smaps_path[64];
  std::snprintf(smaps_path, sizeof(smaps_path), "/proc/%d/smaps_rollup", proc->pid);
  uint64_t priv_clean = 0;
  uint64_t priv_dirty = 0;
  uint64_t rss_kb = 0;
  bool got_smaps = false;
  if (FILE* f = std::fopen(smaps_path, "r")) {
    char line[256];
    while (std::fgets(line, sizeof(line), f)) {
      unsigned long long val = 0;
      if (std::sscanf(line, "Private_Clean: %llu", &val) == 1) {
        priv_clean = val;
        got_smaps = true;
      } else if (std::sscanf(line, "Private_Dirty: %llu", &val) == 1) {
        priv_dirty = val;
        got_smaps = true;
      } else if (std::sscanf(line, "Rss: %llu", &val) == 1) {
        rss_kb = val;
        got_smaps = true;
      }
    }
    std::fclose(f);
  }

  char status_path[64];
  std::snprintf(status_path, sizeof(status_path), "/proc/%d/status", proc->pid);
  uint64_t vm_rss_kb = 0;
  uint64_t vm_hwm_kb = 0;
  uint64_t vm_data_kb = 0;
  uint64_t vm_peak_kb = 0;
  bool got_status = read_proc_status_uint(status_path, "VmRSS:", &vm_rss_kb);
  read_proc_status_uint(status_path, "VmHWM:", &vm_hwm_kb);
  read_proc_status_uint(status_path, "VmData:", &vm_data_kb);
  read_proc_status_uint(status_path, "VmPeak:", &vm_peak_kb);

  if (!got_smaps && !got_status) return 0;

  size_t working_set = static_cast<size_t>((rss_kb ? rss_kb : vm_rss_kb) * 1024ULL);
  size_t peak_ws = static_cast<size_t>(std::max<uint64_t>(vm_hwm_kb * 1024ULL, working_set));
  size_t priv = static_cast<size_t>((priv_clean + priv_dirty) * 1024ULL);
  if (priv == 0) {
    priv = static_cast<size_t>(vm_data_kb ? vm_data_kb * 1024ULL : working_set);
  }
  size_t peak_priv = std::max<size_t>(priv, peak_ws);
  (void)vm_peak_kb;

  out->private_bytes = priv;
  out->peak_private_bytes = peak_priv;
  out->working_set_bytes = working_set;
  out->peak_working_set_bytes = peak_ws;
  return 1;
#elif defined(__APPLE__)
  struct rusage_info_v4 ri;
  std::memset(&ri, 0, sizeof(ri));
  if (::proc_pid_rusage(proc->pid, RUSAGE_INFO_V4, reinterpret_cast<rusage_info_t*>(&ri)) != 0) {
    return 0;
  }
  out->private_bytes = static_cast<size_t>(ri.ri_phys_footprint);
  out->peak_private_bytes =
      static_cast<size_t>(std::max(ri.ri_phys_footprint, ri.ri_lifetime_max_phys_footprint));
  out->working_set_bytes = static_cast<size_t>(ri.ri_resident_size);
  out->peak_working_set_bytes =
      static_cast<size_t>(std::max(ri.ri_resident_size, ri.ri_lifetime_max_phys_footprint));
  return 1;
#else
  return 0;
#endif
}

int feather_sandbox_unix_pid_is_alive(uint32_t pid) {
  if (pid == 0) return 0;
#if defined(__linux__)
  if (is_linux_zombie(pid)) {
    return 0;
  }
#endif
  if (::kill(static_cast<pid_t>(pid), 0) == 0) {
    return 1;
  }
  return errno == EPERM ? 1 : 0;
}

int feather_sandbox_unix_try_virtual_alloc_rwx(uint32_t* out_error) {
  long page_size = ::sysconf(_SC_PAGESIZE);
  size_t len = page_size > 0 ? static_cast<size_t>(page_size) : 4096;
  void* ptr = ::mmap(nullptr, len, PROT_READ | PROT_WRITE | PROT_EXEC,
                     MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  if (ptr == MAP_FAILED) {
    if (out_error) *out_error = static_cast<uint32_t>(errno);
    return 0;
  }
  ::munmap(ptr, len);
  if (out_error) *out_error = 0;
  return 1;
}

int feather_sandbox_unix_try_virtual_protect_rx(uint32_t* out_error) {
  long page_size = ::sysconf(_SC_PAGESIZE);
  size_t len = page_size > 0 ? static_cast<size_t>(page_size) : 4096;
  void* ptr = ::mmap(nullptr, len, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  if (ptr == MAP_FAILED) {
    if (out_error) *out_error = static_cast<uint32_t>(errno);
    return 0;
  }
  int rc = ::mprotect(ptr, len, PROT_READ | PROT_EXEC);
  int saved = errno;
  ::munmap(ptr, len);
  if (rc != 0) {
    if (out_error) *out_error = static_cast<uint32_t>(saved);
    return 0;
  }
  if (out_error) *out_error = 0;
  return 1;
}

int feather_sandbox_unix_try_spawn_child(const char* exe_path,
                                         const char* const* argv,
                                         size_t argc,
                                         uint32_t* out_error) {
  if (!exe_path || exe_path[0] == '\0') {
    if (out_error) *out_error = EINVAL;
    return 0;
  }
  std::vector<std::string> storage;
  storage.reserve(argc + 1);
  storage.emplace_back(exe_path);
  for (size_t i = 0; i < argc; ++i) {
    storage.emplace_back(argv[i] ? argv[i] : "");
  }
  std::vector<char*> c_argv;
  c_argv.reserve(storage.size() + 1);
  for (auto& s : storage) {
    c_argv.push_back(s.data());
  }
  c_argv.push_back(nullptr);

  pid_t pid = ::fork();
  if (pid < 0) {
    if (out_error) *out_error = static_cast<uint32_t>(errno);
    return 0;
  }
  if (pid == 0) {
    ::execv(exe_path, c_argv.data());
    ::_exit(127);
  }
  // Spawning succeeded: terminate and reap the child immediately.
  ::kill(pid, SIGKILL);
  int status = 0;
  while (::waitpid(pid, &status, 0) < 0 && errno == EINTR) {
  }
  if (out_error) *out_error = 0;
  return 1;
}

int feather_sandbox_unix_try_open_process(uint32_t pid, uint32_t* out_error) {
  if (pid == 0) {
    if (out_error) *out_error = EINVAL;
    return 0;
  }
#if defined(__linux__)
  uint8_t byte = 0;
  struct iovec local = {&byte, 1};
  struct iovec remote = {reinterpret_cast<void*>(static_cast<uintptr_t>(0x1000)), 1};
  ssize_t rc = ::process_vm_readv(static_cast<pid_t>(pid), &local, 1, &remote, 1, 0);
  if (rc >= 0) {
    if (out_error) *out_error = 0;
    return 1;
  }
  int err = errno;
  // EFAULT means the kernel permitted inspecting the target process (only the
  // dummy remote address wasn't mapped); EACCES / EPERM means access denied.
  if (err == EFAULT) {
    if (out_error) *out_error = 0;
    return 1;
  }
  if (out_error) *out_error = static_cast<uint32_t>(err);
  return 0;
#elif defined(__APPLE__)
  // Match Linux `process_vm_readv` and Windows `OpenProcess`: attempt to acquire
  // the target's Mach task port via `task_for_pid` (the kernel primitive for
  // cross-process memory/state inspection). XNU denies non-self task ports for
  // sandboxed workers with KERN_FAILURE, which maps to EACCES.
  mach_port_name_t task = MACH_PORT_NULL;
  kern_return_t kr = ::task_for_pid(mach_task_self(), static_cast<int>(pid), &task);
  if (kr == KERN_SUCCESS) {
    if (task != MACH_PORT_NULL && task != mach_task_self()) {
      ::mach_port_deallocate(mach_task_self(), task);
    }
    if (out_error) *out_error = 0;
    return 1;
  }
  if (out_error) *out_error = static_cast<uint32_t>(EACCES);
  return 0;
#else
  if (::kill(static_cast<pid_t>(pid), 0) == 0) {
    if (out_error) *out_error = 0;
    return 1;
  }
  if (out_error) *out_error = static_cast<uint32_t>(errno);
  return 0;
#endif
}

void feather_sandbox_unix_probe_current(FeatherUnixSecurityProbe* out) {
  if (!out) return;
  std::memset(out, 0, sizeof(*out));

  uint32_t rwx_err = 0;
  int rwx_ok = feather_sandbox_unix_try_virtual_alloc_rwx(&rwx_err);
  out->acg_rwx_blocked = (rwx_ok == 0) ? 1 : 0;
  out->acg_error_code = rwx_ok == 0 ? rwx_err : 0;

  int ngroups = ::getgroups(0, nullptr);
  out->enabled_group_count = static_cast<uint32_t>(ngroups > 0 ? ngroups + 1 : 1);

  bool net_blocked = false;
  int sock = ::socket(AF_INET, SOCK_STREAM, 0);
  if (sock >= 0) {
    ::close(sock);
  } else if (errno == EACCES || errno == EPERM) {
    net_blocked = true;
  }

#if defined(__linux__)
  int pdeathsig = 0;
  if (::prctl(PR_GET_PDEATHSIG, &pdeathsig, 0, 0, 0) == 0 && pdeathsig == SIGKILL) {
    out->in_job = 1;
  }

  uint64_t seccomp_mode = 0;
  uint64_t no_new_privs = 0;
  uint64_t cap_eff = 0;
  read_proc_status_uint("/proc/self/status", "Seccomp:", &seccomp_mode);
  read_proc_status_uint("/proc/self/status", "NoNewPrivs:", &no_new_privs);
  read_proc_status_hex("/proc/self/status", "CapEff:", &cap_eff);

  uint32_t priv_bits = 0;
  while (cap_eff != 0) {
    priv_bits += static_cast<uint32_t>(cap_eff & 1ULL);
    cap_eff >>= 1;
  }
  out->privilege_count = priv_bits;

  bool seccomp_active = (seccomp_mode == 2);
  out->acg_policy_enabled = (seccomp_active && out->acg_rwx_blocked) ? 1 : 0;
  out->is_app_container = (seccomp_active && net_blocked) ? 1 : 0;
  out->child_process_restricted = (seccomp_active && no_new_privs == 1) ? 1 : 0;
  out->strict_handle_checks = seccomp_active ? 1 : 0;
  out->extension_points_disabled = (no_new_privs == 1) ? 1 : 0;
  out->win32k_disabled = seccomp_active ? 1 : 0;
  out->integrity_rid =
      (seccomp_active && no_new_privs == 1) ? kSecurityMandatoryLowRid : kSecurityMandatoryMediumRid;
#elif defined(__APPLE__)
  // Query XNU Seatbelt directly: `(deny network*)` blocks `network-outbound`
  // (`connect`) rather than `socket()`, so `sandbox_check` reflects the live
  // kernel policy accurately for each mitigation independently.
  const pid_t self = ::getpid();
  const bool sb_net = net_blocked || (sandbox_check(self, "network-outbound", 0) == 1);
  const bool sb_fork = (sandbox_check(self, "process-fork", 0) == 1);
  const bool sb_write = (sandbox_check(self, "file-write-data", 0) == 1);
  const bool sb_active = sb_net || sb_fork || sb_write;
  out->in_job = 1;
  out->is_app_container = sb_net ? 1 : 0;
  out->acg_policy_enabled = (sb_active && out->acg_rwx_blocked) ? 1 : 0;
  out->child_process_restricted = sb_fork ? 1 : 0;
  out->strict_handle_checks = sb_active ? 1 : 0;
  out->extension_points_disabled = sb_active ? 1 : 0;
  out->win32k_disabled = sb_active ? 1 : 0;
  out->integrity_rid =
      (sb_write || sb_net) ? kSecurityMandatoryLowRid : kSecurityMandatoryMediumRid;
  out->privilege_count = (::geteuid() == 0) ? 1 : 0;
#else
  out->integrity_rid = kSecurityMandatoryMediumRid;
#endif
}

int feather_sandbox_unix_pipe_pair(int* a_read,
                                   int* a_write,
                                   int* b_read,
                                   int* b_write,
                                   uint32_t* out_error) {
  ignore_sigpipe_once();
  if (!a_read || !a_write || !b_read || !b_write) {
    if (out_error) *out_error = EINVAL;
    return 0;
  }
  int p1[2] = {-1, -1};
  int p2[2] = {-1, -1};
  if (create_pipe_cloexec(p1) != 0) {
    if (out_error) *out_error = static_cast<uint32_t>(errno);
    return 0;
  }
  if (create_pipe_cloexec(p2) != 0) {
    if (out_error) *out_error = static_cast<uint32_t>(errno);
    ::close(p1[0]);
    ::close(p1[1]);
    return 0;
  }
  *a_read = p1[0];
  *b_write = p1[1];
  *b_read = p2[0];
  *a_write = p2[1];
  return 1;
}

int feather_sandbox_unix_validate_pipe_fd(int fd, uint32_t* out_error) {
  if (fd < 0) {
    if (out_error) *out_error = EBADF;
    return 0;
  }
  struct stat st;
  if (::fstat(fd, &st) != 0) {
    if (out_error) *out_error = static_cast<uint32_t>(errno);
    return 0;
  }
  if (!S_ISFIFO(st.st_mode)) {
    if (out_error) *out_error = EBADF;
    return 0;
  }
  int flags = ::fcntl(fd, F_GETFD);
  if (flags >= 0) {
    ::fcntl(fd, F_SETFD, flags | FD_CLOEXEC);
  }
  return 1;
}

int feather_sandbox_unix_pipe_read_exact(int fd,
                                         uint8_t* buf,
                                         size_t len,
                                         uint32_t* out_error) {
  if (fd < 0) {
    if (out_error) *out_error = EBADF;
    return FEATHER_UNIX_IPC_INVALID_HANDLE;
  }
  size_t total = 0;
  while (total < len) {
    ssize_t n = ::read(fd, buf + total, len - total);
    if (n < 0) {
      if (errno == EINTR) continue;
      int err = errno;
      if (out_error) *out_error = static_cast<uint32_t>(err);
      if (err == EBADF) return FEATHER_UNIX_IPC_INVALID_HANDLE;
      return FEATHER_UNIX_IPC_IO_ERROR;
    }
    if (n == 0) {
      return total == 0 ? FEATHER_UNIX_IPC_EOF : FEATHER_UNIX_IPC_PARTIAL_EOF;
    }
    total += static_cast<size_t>(n);
  }
  return FEATHER_UNIX_IPC_OK;
}

int feather_sandbox_unix_pipe_write_exact(int fd,
                                          const uint8_t* buf,
                                          size_t len,
                                          uint32_t* out_error) {
  ignore_sigpipe_once();
  if (fd < 0) {
    if (out_error) *out_error = EBADF;
    return FEATHER_UNIX_IPC_INVALID_HANDLE;
  }
  size_t total = 0;
  while (total < len) {
    ssize_t n = ::write(fd, buf + total, len - total);
    if (n < 0) {
      if (errno == EINTR) continue;
      int err = errno;
      if (err == EPIPE) {
        if (out_error) *out_error = static_cast<uint32_t>(err);
        return FEATHER_UNIX_IPC_EOF;
      }
      if (out_error) *out_error = static_cast<uint32_t>(err);
      if (err == EBADF) return FEATHER_UNIX_IPC_INVALID_HANDLE;
      return FEATHER_UNIX_IPC_IO_ERROR;
    }
    if (n == 0) {
      return FEATHER_UNIX_IPC_EOF;
    }
    total += static_cast<size_t>(n);
  }
  return FEATHER_UNIX_IPC_OK;
}

void feather_sandbox_unix_fd_close(int fd) {
  if (fd >= 0) {
    ::close(fd);
  }
}

int feather_sandbox_unix_shm_create(size_t size,
                                    FeatherUnixShmMapping* out,
                                    uint32_t* out_error) {
  if (!out || size == 0 || size > FEATHER_UNIX_MAX_SHM_BYTES) {
    if (out_error) *out_error = EINVAL;
    return FEATHER_UNIX_SHM_INVALID_ARG;
  }

  int fd = -1;
#if defined(__linux__)
  fd = static_cast<int>(::syscall(SYS_memfd_create, "feather-shm", MFD_CLOEXEC | MFD_ALLOW_SEALING));
  if (fd < 0 && errno == EINVAL) {
    fd = static_cast<int>(::syscall(SYS_memfd_create, "feather-shm", MFD_CLOEXEC));
  }
  if (fd < 0) {
    if (out_error) *out_error = static_cast<uint32_t>(errno);
    return FEATHER_UNIX_SHM_CREATE_FAILED;
  }
  fd = ensure_fd_ge3_cloexec(fd);
  if (fd < 0) {
    if (out_error) *out_error = static_cast<uint32_t>(errno);
    return FEATHER_UNIX_SHM_CREATE_FAILED;
  }
#else
  static std::atomic<uint64_t> serial{0};
  const char* tmpdir = std::getenv("TMPDIR");
  if (!tmpdir || tmpdir[0] == '\0') tmpdir = "/tmp";
  int ro_fd = -1;
  char path[PATH_MAX];
  for (int attempt = 0; attempt < 16; ++attempt) {
    uint64_t seq = serial.fetch_add(1, std::memory_order_relaxed);
    std::snprintf(path, sizeof(path), "%s/feather-shm-%d-%llu", tmpdir,
                  static_cast<int>(::getpid()), static_cast<unsigned long long>(seq));
    fd = ::open(path, O_RDWR | O_CREAT | O_EXCL | O_CLOEXEC, 0600);
    if (fd >= 0) {
      ro_fd = ::open(path, O_RDONLY | O_CLOEXEC);
      ::unlink(path);
      break;
    }
    if (errno != EEXIST) break;
  }
  if (fd < 0) {
    if (out_error) *out_error = static_cast<uint32_t>(errno);
    return FEATHER_UNIX_SHM_CREATE_FAILED;
  }
  fd = ensure_fd_ge3_cloexec(fd);
  if (ro_fd >= 0) {
    ro_fd = ensure_fd_ge3_cloexec(ro_fd);
  }
  if (fd < 0 || ro_fd < 0) {
    int saved = errno;
    if (fd >= 0) ::close(fd);
    if (ro_fd >= 0) ::close(ro_fd);
    if (out_error) *out_error = static_cast<uint32_t>(saved);
    return FEATHER_UNIX_SHM_CREATE_FAILED;
  }
#if defined(__APPLE__)
  mac_shm_registry().insert(fd, ro_fd);
#else
  ::close(ro_fd);
#endif
#endif

  int rc = 0;
  do {
    rc = ::ftruncate(fd, static_cast<off_t>(size));
  } while (rc < 0 && errno == EINTR);
  if (rc != 0) {
    int saved = errno;
#if defined(__APPLE__)
    mac_shm_registry().erase_and_close(fd);
#endif
    ::close(fd);
    if (out_error) *out_error = static_cast<uint32_t>(saved);
    return FEATHER_UNIX_SHM_CREATE_FAILED;
  }

#if defined(__linux__)
  // Seal size so a compromised content worker cannot truncate the memfd and
  // induce SIGBUS in the parent broker.
  ::fcntl(fd, F_ADD_SEALS, F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL);
#endif

  int status = validate_and_map_shm_fd(fd, size, 0, true, out, out_error);
  if (status != FEATHER_UNIX_SHM_OK) {
#if defined(__APPLE__)
    mac_shm_registry().erase_and_close(fd);
#endif
    ::close(fd);
  }
  return status;
}

int feather_sandbox_unix_shm_open_inherited(int fd,
                                            size_t size,
                                            uint8_t read_only,
                                            FeatherUnixShmMapping* out,
                                            uint32_t* out_error) {
  return validate_and_map_shm_fd(fd, size, read_only, true, out, out_error);
}

int feather_sandbox_unix_shm_duplicate(int source_fd,
                                       size_t size,
                                       uint8_t read_only,
                                       FeatherUnixShmMapping* out,
                                       uint32_t* out_error) {
  if (!out || size == 0 || size > FEATHER_UNIX_MAX_SHM_BYTES) {
    if (out_error) *out_error = EINVAL;
    return FEATHER_UNIX_SHM_INVALID_ARG;
  }
  uint32_t dup_err = 0;
  int dup_fd = duplicate_shm_fd(source_fd, read_only, &dup_err);
  if (dup_fd < 0) {
    if (out_error) *out_error = dup_err;
    return FEATHER_UNIX_SHM_DUPLICATE_FAILED;
  }
  int status = validate_and_map_shm_fd(dup_fd, size, read_only, true, out, out_error);
  if (status != FEATHER_UNIX_SHM_OK) {
    ::close(dup_fd);
  }
  return status;
}

int feather_sandbox_unix_shm_duplicate_raw(int source_fd,
                                           uint8_t read_only,
                                           int* out_fd,
                                           uint32_t* out_error) {
  if (!out_fd) {
    if (out_error) *out_error = EINVAL;
    return FEATHER_UNIX_SHM_INVALID_ARG;
  }
  uint32_t dup_err = 0;
  int dup_fd = duplicate_shm_fd(source_fd, read_only, &dup_err);
  if (dup_fd < 0) {
    if (out_error) *out_error = dup_err;
    return FEATHER_UNIX_SHM_DUPLICATE_FAILED;
  }
  *out_fd = dup_fd;
  return FEATHER_UNIX_SHM_OK;
}

void feather_sandbox_unix_shm_close(void* view, size_t size, int fd) {
  if (view && size > 0) {
    ::munmap(view, size);
  }
  if (fd >= 0) {
#if defined(__APPLE__)
    mac_shm_registry().erase_and_close(fd);
#endif
    ::close(fd);
  }
}

int feather_sandbox_unix_current_fd_count(uint32_t* out_count) {
  if (!out_count) return 0;
#if defined(__linux__)
  const char* dir_path = "/proc/self/fd";
#elif defined(__APPLE__)
  const char* dir_path = "/dev/fd";
#else
  return 0;
#endif
  DIR* dir = ::opendir(dir_path);
  if (!dir) return 0;
  uint32_t count = 0;
  while (struct dirent* ent = ::readdir(dir)) {
    if (ent->d_name[0] == '.') continue;
    ++count;
  }
  ::closedir(dir);
  // Subtract 1 for the opendir() directory fd itself.
  *out_count = count > 0 ? count - 1 : 0;
  return 1;
}

}  // extern "C"
