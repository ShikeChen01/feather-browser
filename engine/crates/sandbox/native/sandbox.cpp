// Windows content-process sandboxing: AppContainer + Low-Integrity restricted
// token, a private window station and desktop, Win32k lockdown, Kernel
// Arbitrary Code Guard (ACG), child-process restriction, image-load and other
// exploit mitigations, Job Object memory/UI/process limits, explicit
// handle-list inheritance, and pipe IPC.
//
// user32.dll and userenv.dll are loaded at run time, never imported: a
// content process under Win32k lockdown must not have user32 in its import
// table, and the probe binary links this same library.

#include "feather_sandbox.h"

#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef PSAPI_VERSION
#define PSAPI_VERSION 2
#endif

#include <windows.h>
#include <aclapi.h>
#include <psapi.h>
#include <sddl.h>

#include <algorithm>
#include <atomic>
#include <cstdint>
#include <cwchar>
#include <mutex>
#include <new>
#include <string>
#include <utility>
#include <vector>

#ifndef ERROR_DYNAMIC_CODE_BLOCKED
#define ERROR_DYNAMIC_CODE_BLOCKED 1655L
#endif

#ifndef PROCESS_CREATION_CHILD_PROCESS_RESTRICTED
#define PROCESS_CREATION_CHILD_PROCESS_RESTRICTED 0x01
#endif

#ifndef PROCESS_CREATION_ALL_APPLICATION_PACKAGES_OPT_OUT
#define PROCESS_CREATION_ALL_APPLICATION_PACKAGES_OPT_OUT 0x01
#endif

#ifndef CWF_CREATE_ONLY
#define CWF_CREATE_ONLY 0x00000001
#endif

namespace {

constexpr DWORD kPipeBufferSize = 64 * 1024;
constexpr size_t kPipeChunkSize = 64 * 1024;

constexpr wchar_t kEnvIpcRead[] = L"FEATHER_SANDBOX_IPC_READ";
constexpr wchar_t kEnvIpcWrite[] = L"FEATHER_SANDBOX_IPC_WRITE";

inline bool is_valid_handle(HANDLE h) {
  return h != nullptr && h != INVALID_HANDLE_VALUE;
}

// Copies `text` into a fixed FEATHER_SANDBOX_TEXT_CAP buffer, truncating.
void copy_text(wchar_t* dst, const wchar_t* text) {
  if (!dst) return;
  dst[0] = L'\0';
  if (!text) return;
  size_t i = 0;
  for (; i + 1 < FEATHER_SANDBOX_TEXT_CAP && text[i] != L'\0'; ++i) {
    dst[i] = text[i];
  }
  dst[i] = L'\0';
}

// RAII owner for LocalAlloc'd memory (SDDL conversions, security info).
struct LocalGuard {
  HLOCAL p = nullptr;
  LocalGuard() = default;
  LocalGuard(const LocalGuard&) = delete;
  LocalGuard& operator=(const LocalGuard&) = delete;
  ~LocalGuard() {
    if (p) LocalFree(p);
  }
};

// Resolves an export of a System32 DLL loaded at run time. The module is kept
// loaded for the life of the process.
FARPROC system_proc(const wchar_t* dll, const char* name, DWORD* err) {
  HMODULE module = LoadLibraryExW(dll, nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32);
  if (!module) {
    if (err) *err = GetLastError();
    return nullptr;
  }
  FARPROC proc = GetProcAddress(module, name);
  if (!proc && err) *err = GetLastError();
  return proc;
}

template <typename Fn>
Fn system_fn(const wchar_t* dll, const char* name, DWORD* err) {
  return reinterpret_cast<Fn>(reinterpret_cast<void*>(system_proc(dll, name, err)));
}

// The user32 entry points the broker and the probes use.
struct User32Api {
  decltype(&::CreateWindowStationW) create_window_station = nullptr;
  decltype(&::CloseWindowStation) close_window_station = nullptr;
  decltype(&::GetProcessWindowStation) get_process_window_station = nullptr;
  decltype(&::SetProcessWindowStation) set_process_window_station = nullptr;
  decltype(&::OpenWindowStationW) open_window_station = nullptr;
  decltype(&::CreateDesktopW) create_desktop = nullptr;
  decltype(&::CloseDesktop) close_desktop = nullptr;
  decltype(&::FindWindowW) find_window = nullptr;
  decltype(&::GetUserObjectInformationW) get_user_object_information = nullptr;
  decltype(&::GetThreadDesktop) get_thread_desktop = nullptr;
  DWORD load_error = 0;
  bool ok = false;
};

const User32Api& user32_api() {
  static const User32Api api = [] {
    User32Api a;
    DWORD err = 0;
    a.create_window_station =
        system_fn<decltype(a.create_window_station)>(L"user32.dll", "CreateWindowStationW", &err);
    a.close_window_station =
        system_fn<decltype(a.close_window_station)>(L"user32.dll", "CloseWindowStation", &err);
    a.get_process_window_station = system_fn<decltype(a.get_process_window_station)>(
        L"user32.dll", "GetProcessWindowStation", &err);
    a.set_process_window_station = system_fn<decltype(a.set_process_window_station)>(
        L"user32.dll", "SetProcessWindowStation", &err);
    a.open_window_station =
        system_fn<decltype(a.open_window_station)>(L"user32.dll", "OpenWindowStationW", &err);
    a.create_desktop = system_fn<decltype(a.create_desktop)>(L"user32.dll", "CreateDesktopW", &err);
    a.close_desktop = system_fn<decltype(a.close_desktop)>(L"user32.dll", "CloseDesktop", &err);
    a.find_window = system_fn<decltype(a.find_window)>(L"user32.dll", "FindWindowW", &err);
    a.get_user_object_information = system_fn<decltype(a.get_user_object_information)>(
        L"user32.dll", "GetUserObjectInformationW", &err);
    a.get_thread_desktop =
        system_fn<decltype(a.get_thread_desktop)>(L"user32.dll", "GetThreadDesktop", &err);
    a.ok = a.create_window_station && a.close_window_station && a.get_process_window_station &&
           a.set_process_window_station && a.open_window_station && a.create_desktop &&
           a.close_desktop && a.find_window && a.get_user_object_information &&
           a.get_thread_desktop;
    a.load_error = a.ok ? 0 : (err != 0 ? err : ERROR_PROC_NOT_FOUND);
    return a;
  }();
  return api;
}

// The userenv AppContainer entry points.
using DeriveAppContainerSidFn = HRESULT(WINAPI*)(PCWSTR, PSID*);
using CreateAppContainerProfileFn =
    HRESULT(WINAPI*)(PCWSTR, PCWSTR, PCWSTR, PSID_AND_ATTRIBUTES, DWORD, PSID*);
using DeleteAppContainerProfileFn = HRESULT(WINAPI*)(PCWSTR);

// RAII owner for a SID returned by userenv (freed with FreeSid).
struct UserenvSid {
  PSID sid = nullptr;
  UserenvSid() = default;
  UserenvSid(const UserenvSid&) = delete;
  UserenvSid& operator=(const UserenvSid&) = delete;
  ~UserenvSid() {
    if (sid) FreeSid(sid);
  }
};

bool sid_to_string(PSID sid, std::wstring& out) {
  LocalGuard text;
  LPWSTR raw = nullptr;
  if (!ConvertSidToStringSidW(sid, &raw)) return false;
  text.p = raw;
  out.assign(raw);
  return true;
}

// Derives the AppContainer SID for `name` (no profile is needed).
bool derive_app_container_sid(const wchar_t* name, UserenvSid& out, DWORD& err) {
  auto derive = system_fn<DeriveAppContainerSidFn>(
      L"userenv.dll", "DeriveAppContainerSidFromAppContainerName", &err);
  if (!derive) return false;
  const HRESULT hr = derive(name, &out.sid);
  if (FAILED(hr)) {
    err = static_cast<DWORD>(hr);
    out.sid = nullptr;
    return false;
  }
  return true;
}

// ntdll's NtCreateLowBoxToken: builds an AppContainer ("lowbox") token from
// an existing token without a registered profile. Stable since Windows 8 and
// what Chromium's sandbox uses for its lowbox mode.
struct NtObjectAttributes {
  ULONG Length;
  HANDLE RootDirectory;
  void* ObjectName;
  ULONG Attributes;
  void* SecurityDescriptor;
  void* SecurityQualityOfService;
};
using NtCreateLowBoxTokenFn = LONG(NTAPI*)(PHANDLE,
                                           HANDLE,
                                           ACCESS_MASK,
                                           NtObjectAttributes*,
                                           PSID,
                                           ULONG,
                                           PSID_AND_ATTRIBUTES,
                                           ULONG,
                                           HANDLE*);

// Adds an ACE granting `sid` GENERIC_ALL to the token's default DACL, so
// objects the child creates stay usable by the child itself.
bool add_sid_to_default_dacl(HANDLE token, PSID sid, DWORD& err) {
  DWORD needed = 0;
  GetTokenInformation(token, TokenDefaultDacl, nullptr, 0, &needed);
  if (GetLastError() != ERROR_INSUFFICIENT_BUFFER || needed == 0) {
    err = GetLastError();
    return false;
  }
  std::vector<uint64_t> buf((needed + sizeof(uint64_t) - 1) / sizeof(uint64_t));
  if (!GetTokenInformation(token, TokenDefaultDacl, buf.data(), needed, &needed)) {
    err = GetLastError();
    return false;
  }
  const auto* current = reinterpret_cast<const TOKEN_DEFAULT_DACL*>(buf.data());

  EXPLICIT_ACCESS_W ea = {};
  ea.grfAccessPermissions = GENERIC_ALL;
  ea.grfAccessMode = GRANT_ACCESS;
  ea.grfInheritance = NO_INHERITANCE;
  ea.Trustee.TrusteeForm = TRUSTEE_IS_SID;
  ea.Trustee.TrusteeType = TRUSTEE_IS_WELL_KNOWN_GROUP;
  ea.Trustee.ptstrName = static_cast<LPWSTR>(sid);

  LocalGuard acl_guard;
  PACL new_dacl = nullptr;
  const DWORD rc = SetEntriesInAclW(1, &ea, current->DefaultDacl, &new_dacl);
  if (rc != ERROR_SUCCESS) {
    err = rc;
    return false;
  }
  acl_guard.p = new_dacl;
  TOKEN_DEFAULT_DACL next = {};
  next.DefaultDacl = new_dacl;
  if (!SetTokenInformation(token, TokenDefaultDacl, &next, sizeof(next))) {
    err = GetLastError();
    return false;
  }
  return true;
}

// Builds a primary lowbox token for `package_sid` with no capabilities and no
// named-object directory from `base` (the restricted token, or the caller's
// own token when `base` is null).
bool create_lowbox_token(HANDLE base, PSID package_sid, HANDLE& out, DWORD& err) {
  auto create = system_fn<NtCreateLowBoxTokenFn>(L"ntdll.dll", "NtCreateLowBoxToken", &err);
  if (!create) return false;

  HANDLE own = nullptr;
  if (!base) {
    if (!OpenProcessToken(GetCurrentProcess(),
                          TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY, &own)) {
      err = GetLastError();
      return false;
    }
    base = own;
  }
  NtObjectAttributes attrs = {};
  attrs.Length = sizeof(attrs);
  HANDLE lowbox = nullptr;
  const LONG status =
      create(&lowbox, base, TOKEN_ALL_ACCESS, &attrs, package_sid, 0, nullptr, 0, nullptr);
  if (own) CloseHandle(own);
  if (status < 0 || !lowbox) {
    err = static_cast<DWORD>(status);
    return false;
  }
  if (!add_sid_to_default_dacl(lowbox, package_sid, err)) {
    CloseHandle(lowbox);
    return false;
  }
  out = lowbox;
  return true;
}

// Returns the string SID of the current process's user.
bool current_user_sid_string(std::wstring& out) {
  HANDLE raw = nullptr;
  if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw)) return false;
  DWORD needed = 0;
  GetTokenInformation(raw, TokenUser, nullptr, 0, &needed);
  if (GetLastError() != ERROR_INSUFFICIENT_BUFFER || needed == 0) {
    CloseHandle(raw);
    return false;
  }
  std::vector<uint64_t> buf((needed + sizeof(uint64_t) - 1) / sizeof(uint64_t));
  const BOOL ok = GetTokenInformation(raw, TokenUser, buf.data(), needed, &needed);
  CloseHandle(raw);
  if (!ok) return false;
  const auto* user = reinterpret_cast<const TOKEN_USER*>(buf.data());
  return sid_to_string(user->User.Sid, out);
}

// A non-interactive window station and a desktop of its own for one
// sandboxed process. The child is pointed at "winsta\desktop" through
// STARTUPINFO.lpDesktop, so if it ever connects to win32k it sees no window of
// the user's, and none of WinSta0's clipboard, global atoms or hooks.
//
// CreateWindowStationW(NULL) returns the logon session's non-interactive
// station ("Service-0x0-<luid>$"), the same one on every call, so children of
// one broker share that station (its clipboard and atom table) but never a
// desktop. The station is destroyed when the last handle to it closes.
struct PrivateDesktop {
  HWINSTA winsta = nullptr;
  HDESK desktop = nullptr;
  std::wstring full_name;

  PrivateDesktop() = default;
  PrivateDesktop(const PrivateDesktop&) = delete;
  PrivateDesktop& operator=(const PrivateDesktop&) = delete;
  PrivateDesktop(PrivateDesktop&& other) noexcept
      : winsta(other.winsta), desktop(other.desktop), full_name(std::move(other.full_name)) {
    other.winsta = nullptr;
    other.desktop = nullptr;
  }
  PrivateDesktop& operator=(PrivateDesktop&& other) noexcept {
    if (this != &other) {
      close();
      winsta = other.winsta;
      desktop = other.desktop;
      full_name = std::move(other.full_name);
      other.winsta = nullptr;
      other.desktop = nullptr;
    }
    return *this;
  }
  ~PrivateDesktop() { close(); }

  void close() noexcept {
    const User32Api& api = user32_api();
    if (desktop && api.ok) api.close_desktop(desktop);
    if (winsta && api.ok) api.close_window_station(winsta);
    desktop = nullptr;
    winsta = nullptr;
  }
};

// SetProcessWindowStation is process-wide; serialise the switch so two
// launches never interleave.
std::mutex g_window_station_lock;
std::atomic<uint32_t> g_launch_counter{0};

// Opens the non-interactive window station and creates a fresh desktop on it
// whose DACL grants only SYSTEM, the user, and (when given) the child's
// AppContainer SID, labelled Low so a Low-integrity child can use it. (The
// same descriptor is offered for the station, but Windows only applies it if
// this call is the one that creates the station.)
bool create_private_desktop(const std::wstring& package_sid,
                            PrivateDesktop& out,
                            DWORD& err) {
  const User32Api& api = user32_api();
  if (!api.ok) {
    err = api.load_error;
    return false;
  }
  std::wstring user_sid;
  if (!current_user_sid_string(user_sid)) {
    err = GetLastError();
    return false;
  }
  // When multiple sandboxed workers run concurrently in a non-interactive session,
  // Windows may reuse the same anonymous window station across launches. Granting
  // ALL APPLICATION PACKAGES (AC) on the station lets each worker traverse to its
  // own desktop, while each private desktop DACL remains locked strictly to that
  // single worker's unique AppContainer package SID.
  std::wstring winsta_sddl = L"D:P(A;;GA;;;SY)(A;;GA;;;" + user_sid + L")";
  if (!package_sid.empty()) {
    winsta_sddl += L"(A;;GA;;;AC)(A;;GA;;;" + package_sid + L")";
  }
  winsta_sddl += L"S:(ML;;NW;;;LW)";

  std::wstring desktop_sddl = L"D:P(A;;GA;;;SY)(A;;GA;;;" + user_sid + L")";
  if (!package_sid.empty()) {
    desktop_sddl += L"(A;;GA;;;" + package_sid + L")";
  }
  desktop_sddl += L"S:(ML;;NW;;;LW)";

  LocalGuard winsta_sd_guard;
  PSECURITY_DESCRIPTOR raw_winsta_sd = nullptr;
  if (!ConvertStringSecurityDescriptorToSecurityDescriptorW(
          winsta_sddl.c_str(), SDDL_REVISION_1, &raw_winsta_sd, nullptr)) {
    err = GetLastError();
    return false;
  }
  winsta_sd_guard.p = raw_winsta_sd;
  SECURITY_ATTRIBUTES winsta_sa = {};
  winsta_sa.nLength = sizeof(winsta_sa);
  winsta_sa.lpSecurityDescriptor = raw_winsta_sd;
  winsta_sa.bInheritHandle = FALSE;

  LocalGuard desktop_sd_guard;
  PSECURITY_DESCRIPTOR raw_desktop_sd = nullptr;
  if (!ConvertStringSecurityDescriptorToSecurityDescriptorW(
          desktop_sddl.c_str(), SDDL_REVISION_1, &raw_desktop_sd, nullptr)) {
    err = GetLastError();
    return false;
  }
  desktop_sd_guard.p = raw_desktop_sd;
  SECURITY_ATTRIBUTES desktop_sa = {};
  desktop_sa.nLength = sizeof(desktop_sa);
  desktop_sa.lpSecurityDescriptor = raw_desktop_sd;
  desktop_sa.bInheritHandle = FALSE;

  // Creating a named window station needs a privilege a normal user lacks,
  // so let Windows pick the name and read it back. Desktop names are unique
  // per launch in case Windows hands back a window station already in use.
  const uint32_t serial = g_launch_counter.fetch_add(1, std::memory_order_relaxed);
  const std::wstring desktop_name = L"FeatherContent_" + std::to_wstring(GetCurrentProcessId()) +
                                    L"_" + std::to_wstring(serial);

  std::lock_guard<std::mutex> lock(g_window_station_lock);
  PrivateDesktop result;
  result.winsta = api.create_window_station(nullptr, 0, WINSTA_ALL_ACCESS, &winsta_sa);
  if (!result.winsta) {
    err = GetLastError();
    return false;
  }
  wchar_t winsta_name[128] = {};
  DWORD name_bytes = 0;
  if (!api.get_user_object_information(result.winsta, UOI_NAME, winsta_name,
                                       sizeof(winsta_name) - sizeof(wchar_t), &name_bytes)) {
    err = GetLastError();
    return false;
  }
  HWINSTA previous = api.get_process_window_station();
  if (!previous || !api.set_process_window_station(result.winsta)) {
    err = GetLastError();
    return false;
  }
  result.desktop = api.create_desktop(desktop_name.c_str(), nullptr, nullptr, 0,
                                      GENERIC_ALL, &desktop_sa);
  const DWORD desktop_err = result.desktop ? 0 : GetLastError();
  // Always switch back, even if the desktop could not be created.
  if (!api.set_process_window_station(previous)) {
    err = GetLastError();
    return false;
  }
  if (!result.desktop) {
    err = desktop_err;
    return false;
  }
  result.full_name = std::wstring(winsta_name) + L"\\" + desktop_name;
  out = std::move(result);
  return true;
}

// RAII owner for a Win32 HANDLE.
struct Handle {
  HANDLE h = nullptr;

  Handle() = default;
  explicit Handle(HANDLE raw) : h(raw) {}
  Handle(const Handle&) = delete;
  Handle& operator=(const Handle&) = delete;

  Handle(Handle&& other) noexcept : h(other.h) { other.h = nullptr; }
  Handle& operator=(Handle&& other) noexcept {
    if (this != &other) {
      reset();
      h = other.h;
      other.h = nullptr;
    }
    return *this;
  }

  ~Handle() { reset(); }

  void reset(HANDLE next = nullptr) noexcept {
    if (is_valid_handle(h)) {
      CloseHandle(h);
    }
    h = next;
  }

  HANDLE get() const noexcept { return h; }
  HANDLE* put() noexcept {
    reset();
    return &h;
  }
  HANDLE release() noexcept {
    HANDLE out = h;
    h = nullptr;
    return out;
  }
  explicit operator bool() const noexcept { return is_valid_handle(h); }
};

// RAII owner for an AllocateAndInitializeSid SID.
struct SidGuard {
  PSID sid = nullptr;
  SidGuard() = default;
  SidGuard(const SidGuard&) = delete;
  SidGuard& operator=(const SidGuard&) = delete;
  ~SidGuard() {
    if (sid) FreeSid(sid);
  }
  PSID get() const noexcept { return sid; }
  PSID* put() noexcept {
    if (sid) {
      FreeSid(sid);
      sid = nullptr;
    }
    return &sid;
  }
};

// RAII owner for GetEnvironmentStringsW.
struct EnvStringsGuard {
  LPWCH block = nullptr;
  explicit EnvStringsGuard(LPWCH b) : block(b) {}
  EnvStringsGuard(const EnvStringsGuard&) = delete;
  EnvStringsGuard& operator=(const EnvStringsGuard&) = delete;
  ~EnvStringsGuard() {
    if (block) FreeEnvironmentStringsW(block);
  }
};

// RAII owner for PROC_THREAD_ATTRIBUTE_LIST.
struct AttrList {
  std::vector<uint64_t> storage;
  LPPROC_THREAD_ATTRIBUTE_LIST list = nullptr;

  AttrList() = default;
  AttrList(const AttrList&) = delete;
  AttrList& operator=(const AttrList&) = delete;

  ~AttrList() {
    if (list) DeleteProcThreadAttributeList(list);
  }

  bool init(DWORD count) {
    SIZE_T bytes = 0;
    InitializeProcThreadAttributeList(nullptr, count, 0, &bytes);
    if (GetLastError() != ERROR_INSUFFICIENT_BUFFER || bytes == 0) {
      return false;
    }
    storage.assign((bytes + sizeof(uint64_t) - 1) / sizeof(uint64_t), 0);
    auto* ptr = reinterpret_cast<LPPROC_THREAD_ATTRIBUTE_LIST>(storage.data());
    if (!InitializeProcThreadAttributeList(ptr, count, 0, &bytes)) {
      return false;
    }
    list = ptr;
    return true;
  }
};

// Terminates a newly spawned suspended process if any subsequent setup fails.
struct SuspendedProcessGuard {
  HANDLE process = nullptr;
  bool armed = true;

  explicit SuspendedProcessGuard(HANDLE p) : process(p) {}
  SuspendedProcessGuard(const SuspendedProcessGuard&) = delete;
  SuspendedProcessGuard& operator=(const SuspendedProcessGuard&) = delete;

  void disarm() noexcept { armed = false; }

  ~SuspendedProcessGuard() {
    if (armed && is_valid_handle(process)) {
      TerminateProcess(process, 1);
      WaitForSingleObject(process, 2000);
    }
  }
};

// Owned state behind the opaque `process` pointer returned to Rust.
struct FeatherSandboxProcess {
  PrivateDesktop desktop;
  Handle process;
  Handle job;
  DWORD pid = 0;
};

int fail(FeatherSandboxSpawnResult* out, FeatherSandboxStage stage) {
  out->stage = static_cast<uint32_t>(stage);
  out->error = GetLastError();
  return 0;
}

int fail_with(FeatherSandboxSpawnResult* out, FeatherSandboxStage stage, DWORD err) {
  out->stage = static_cast<uint32_t>(stage);
  out->error = err;
  return 0;
}

bool create_anonymous_pipe(Handle& read_end, Handle& write_end) {
  SECURITY_ATTRIBUTES sa = {};
  sa.nLength = sizeof(sa);
  sa.lpSecurityDescriptor = nullptr;
  sa.bInheritHandle = FALSE;
  return CreatePipe(read_end.put(), write_end.put(), &sa, kPipeBufferSize) != FALSE;
}

bool env_key_equals(const std::wstring& entry, const wchar_t* name) {
  const size_t eq = entry.find(L'=', 1);
  if (eq == std::wstring::npos) return false;
  const size_t name_len = std::wcslen(name);
  if (eq != name_len) return false;
  return CompareStringOrdinal(entry.c_str(), static_cast<int>(eq), name,
                              static_cast<int>(name_len), TRUE) == CSTR_EQUAL;
}

bool env_entry_less(const std::wstring& a, const std::wstring& b) {
  const size_t a_eq = a.find(L'=', 1);
  const size_t b_eq = b.find(L'=', 1);
  const int a_len = static_cast<int>(a_eq == std::wstring::npos ? a.size() : a_eq);
  const int b_len = static_cast<int>(b_eq == std::wstring::npos ? b.size() : b_eq);
  const int cmp = CompareStringOrdinal(a.c_str(), a_len, b.c_str(), b_len, TRUE);
  if (cmp != CSTR_EQUAL) return cmp == CSTR_LESS_THAN;
  return a < b;
}

bool env_name_equals(const std::wstring& a, const wchar_t* b) {
  if (!b) return false;
  const size_t b_len = std::wcslen(b);
  if (a.size() != b_len) return false;
  return CompareStringOrdinal(a.c_str(), static_cast<int>(a.size()), b,
                              static_cast<int>(b_len), TRUE) == CSTR_EQUAL;
}

bool is_valid_extra_env_key(const wchar_t* key) {
  if (!key || key[0] == L'\0') return false;
  for (const wchar_t* p = key; *p != L'\0'; ++p) {
    if (*p == L'=') return false;
  }
  const std::wstring key_str(key);
  if (env_name_equals(key_str, kEnvIpcRead) || env_name_equals(key_str, kEnvIpcWrite)) {
    return false;
  }
  return true;
}

bool has_duplicate_env_key(const std::vector<std::pair<std::wstring, std::wstring>>& pairs,
                           const wchar_t* key) {
  for (const auto& kv : pairs) {
    if (env_name_equals(kv.first, key)) return true;
  }
  return false;
}

// Clones the current process environment and injects the two child IPC pipe
// handles (FEATHER_SANDBOX_IPC_READ / FEATHER_SANDBOX_IPC_WRITE) plus any
// extra shared-memory or caller-specified environment pairs.
bool build_child_environment(
    HANDLE child_read,
    HANDLE child_write,
    const std::vector<std::pair<std::wstring, std::wstring>>& extra_env,
    std::vector<wchar_t>& out_block) {
  EnvStringsGuard env_guard(GetEnvironmentStringsW());
  if (!env_guard.block) return false;

  std::vector<std::wstring> entries;
  const wchar_t* cursor = env_guard.block;
  while (*cursor != L'\0') {
    const size_t len = std::wcslen(cursor);
    std::wstring entry(cursor, len);
    bool skip = env_key_equals(entry, kEnvIpcRead) || env_key_equals(entry, kEnvIpcWrite);
    if (!skip) {
      for (const auto& kv : extra_env) {
        if (env_key_equals(entry, kv.first.c_str())) {
          skip = true;
          break;
        }
      }
    }
    if (!skip) {
      entries.push_back(std::move(entry));
    }
    cursor += len + 1;
  }

  entries.push_back(std::wstring(kEnvIpcRead) + L"=" +
                    std::to_wstring(reinterpret_cast<uintptr_t>(child_read)));
  entries.push_back(std::wstring(kEnvIpcWrite) + L"=" +
                    std::to_wstring(reinterpret_cast<uintptr_t>(child_write)));
  for (const auto& kv : extra_env) {
    entries.push_back(kv.first + L"=" + kv.second);
  }

  std::sort(entries.begin(), entries.end(), env_entry_less);

  out_block.clear();
  for (const auto& entry : entries) {
    out_block.insert(out_block.end(), entry.begin(), entry.end());
    out_block.push_back(L'\0');
  }
  if (out_block.empty()) {
    out_block.push_back(L'\0');
  }
  out_block.push_back(L'\0');
  return true;
}

// Maps `size` bytes of section handle `h` (read-only or read-write) and
// validates the resulting VAD entry with VirtualQuery so a corrupt/oversized
// `size` can never produce an out-of-bounds view.
int map_and_validate_shm(HANDLE h,
                         size_t size,
                         bool read_only,
                         void** out_view,
                         uint32_t* out_error) {
  if (out_view) *out_view = nullptr;
  if (out_error) *out_error = 0;
  if (!out_view || size == 0 || size > FEATHER_SANDBOX_MAX_SHM_BYTES) {
    if (out_error) *out_error = ERROR_INVALID_PARAMETER;
    return FEATHER_SHM_INVALID_ARG;
  }
  if (!is_valid_handle(h)) {
    if (out_error) *out_error = ERROR_INVALID_HANDLE;
    return FEATHER_SHM_INVALID_HANDLE;
  }

  const DWORD access = read_only ? FILE_MAP_READ : (FILE_MAP_READ | FILE_MAP_WRITE);
  SetLastError(0);
  void* view = MapViewOfFile(h, access, 0, 0, size);
  if (!view) {
    const DWORD err = GetLastError();
    if (err == ERROR_INVALID_HANDLE) {
      if (out_error) *out_error = err;
      return FEATHER_SHM_INVALID_HANDLE;
    }
    if (err == ERROR_ACCESS_DENIED || err == ERROR_NOT_ENOUGH_MEMORY ||
        err == ERROR_INVALID_PARAMETER) {
      // Distinguish "requested size exceeds section size" from "access denied":
      // a 1-byte map with the exact same access succeeds iff rights are valid.
      void* probe = MapViewOfFile(h, access, 0, 0, 1);
      if (probe != nullptr) {
        UnmapViewOfFile(probe);
        if (out_error) *out_error = err;
        return FEATHER_SHM_SIZE_MISMATCH;
      }
    }
    if (out_error) *out_error = err;
    return FEATHER_SHM_MAP_FAILED;
  }

  MEMORY_BASIC_INFORMATION mbi = {};
  if (VirtualQuery(view, &mbi, sizeof(mbi)) < sizeof(mbi)) {
    const DWORD err = GetLastError();
    UnmapViewOfFile(view);
    if (out_error) *out_error = err;
    return FEATHER_SHM_MAP_FAILED;
  }

  const DWORD base_protect = mbi.Protect & 0xFFu;
  const bool protect_ok = read_only
                              ? (base_protect == PAGE_READONLY || base_protect == PAGE_READWRITE)
                              : (base_protect == PAGE_READWRITE);
  if (mbi.BaseAddress != view || mbi.State != MEM_COMMIT || mbi.Type != MEM_MAPPED ||
      mbi.RegionSize < size || !protect_ok) {
    UnmapViewOfFile(view);
    if (out_error) *out_error = ERROR_INVALID_PARAMETER;
    return FEATHER_SHM_SIZE_MISMATCH;
  }

  *out_view = view;
  return FEATHER_SHM_OK;
}

bool create_low_integrity_restricted_token(Handle& out_token) {
  Handle process_token;
  if (!OpenProcessToken(GetCurrentProcess(),
                        TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_QUERY |
                            TOKEN_ADJUST_DEFAULT,
                        process_token.put())) {
    return false;
  }

  Handle restricted;
  if (!CreateRestrictedToken(process_token.get(), DISABLE_MAX_PRIVILEGE, 0, nullptr, 0,
                             nullptr, 0, nullptr, restricted.put())) {
    return false;
  }

  SID_IDENTIFIER_AUTHORITY mandatory_auth = SECURITY_MANDATORY_LABEL_AUTHORITY;
  SidGuard low_sid;
  if (!AllocateAndInitializeSid(&mandatory_auth, 1, SECURITY_MANDATORY_LOW_RID, 0, 0, 0,
                                0, 0, 0, 0, low_sid.put())) {
    return false;
  }

  TOKEN_MANDATORY_LABEL tml = {};
  tml.Label.Attributes = SE_GROUP_INTEGRITY;
  tml.Label.Sid = low_sid.get();
  const DWORD tml_size =
      static_cast<DWORD>(sizeof(TOKEN_MANDATORY_LABEL) + GetLengthSid(low_sid.get()));
  if (!SetTokenInformation(restricted.get(), TokenIntegrityLevel, &tml, tml_size)) {
    return false;
  }

  out_token = std::move(restricted);
  return true;
}

uint32_t query_current_integrity_rid() {
  Handle token;
  if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, token.put())) {
    return 0;
  }
  DWORD needed = 0;
  GetTokenInformation(token.get(), TokenIntegrityLevel, nullptr, 0, &needed);
  if (GetLastError() != ERROR_INSUFFICIENT_BUFFER ||
      needed < sizeof(TOKEN_MANDATORY_LABEL)) {
    return 0;
  }
  std::vector<uint8_t> buf(needed);
  if (!GetTokenInformation(token.get(), TokenIntegrityLevel, buf.data(), needed,
                           &needed)) {
    return 0;
  }
  const auto* tml = reinterpret_cast<const TOKEN_MANDATORY_LABEL*>(buf.data());
  if (!tml->Label.Sid || !IsValidSid(tml->Label.Sid)) {
    return 0;
  }
  const PUCHAR count = GetSidSubAuthorityCount(tml->Label.Sid);
  if (!count || *count == 0) {
    return 0;
  }
  const PDWORD rid = GetSidSubAuthority(tml->Label.Sid, static_cast<DWORD>(*count - 1));
  return rid ? static_cast<uint32_t>(*rid) : 0;
}

int spawn_impl(const wchar_t* exe_path,
               const wchar_t* command_line,
               const FeatherSandboxPolicy* policy,
               const FeatherSandboxSpawnOptions* options,
               FeatherSandboxSpawnResult* out) {
  if (!exe_path || exe_path[0] == L'\0' || !policy) {
    return fail_with(out, FEATHER_SANDBOX_INVALID_ARG, ERROR_INVALID_PARAMETER);
  }
  if (policy->has_job_memory_limit && policy->job_memory_limit_bytes == 0) {
    return fail_with(out, FEATHER_SANDBOX_INVALID_ARG, ERROR_INVALID_PARAMETER);
  }
  if (options) {
    if (options->extra_handle_count > FEATHER_SANDBOX_MAX_EXTRA_HANDLES ||
        (options->extra_handle_count > 0 && !options->extra_handles)) {
      return fail_with(out, FEATHER_SANDBOX_INVALID_ARG, ERROR_INVALID_PARAMETER);
    }
    if (options->extra_env_count > FEATHER_SANDBOX_MAX_EXTRA_ENV ||
        (options->extra_env_count > 0 && !options->extra_env)) {
      return fail_with(out, FEATHER_SANDBOX_INVALID_ARG, ERROR_INVALID_PARAMETER);
    }
  }

  // 1. Create bidirectional anonymous IPC pipes (non-inheritable initially).
  Handle p2c_read;
  Handle p2c_write;
  Handle c2p_read;
  Handle c2p_write;
  if (!create_anonymous_pipe(p2c_read, p2c_write) ||
      !create_anonymous_pipe(c2p_read, c2p_write)) {
    return fail(out, FEATHER_SANDBOX_PIPE);
  }

  // Mark ONLY the two child ends inheritable; parent ends remain private.
  if (!SetHandleInformation(p2c_read.get(), HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) ||
      !SetHandleInformation(c2p_write.get(), HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT)) {
    return fail(out, FEATHER_SANDBOX_PIPE);
  }

  // 1b. Duplicate any explicitly shared section handles with least-privilege
  //     access and bInheritHandle = TRUE. Temporary duplicates are owned by
  //     `dup_extra_handles` and closed automatically when spawn_impl exits.
  std::vector<Handle> dup_extra_handles;
  std::vector<HANDLE> inherit_handles;
  inherit_handles.push_back(p2c_read.get());
  inherit_handles.push_back(c2p_write.get());
  std::vector<std::pair<std::wstring, std::wstring>> extra_env_entries;
  std::vector<uint64_t> inherited_handle_values;

  if (options) {
    dup_extra_handles.reserve(options->extra_handle_count);
    inherit_handles.reserve(2 + options->extra_handle_count);
    inherited_handle_values.reserve(options->extra_handle_count);

    for (size_t i = 0; i < options->extra_handle_count; ++i) {
      const FeatherExtraHandle& eh = options->extra_handles[i];
      HANDLE src = static_cast<HANDLE>(eh.source_handle);
      if (!is_valid_handle(src) || eh.byte_size == 0 ||
          eh.byte_size > FEATHER_SANDBOX_MAX_SHM_BYTES) {
        return fail_with(out, FEATHER_SANDBOX_INVALID_ARG, ERROR_INVALID_PARAMETER);
      }
      const DWORD access = eh.read_only ? FILE_MAP_READ : (FILE_MAP_READ | FILE_MAP_WRITE);
      Handle dup;
      if (!DuplicateHandle(GetCurrentProcess(), src, GetCurrentProcess(), dup.put(), access,
                           TRUE, 0)) {
        return fail(out, FEATHER_SANDBOX_SHM);
      }
      const uint64_t handle_val =
          static_cast<uint64_t>(reinterpret_cast<uintptr_t>(dup.get()));
      inherit_handles.push_back(dup.get());
      inherited_handle_values.push_back(handle_val);
      dup_extra_handles.push_back(std::move(dup));

      if (eh.handle_env && eh.handle_env[0] != L'\0') {
        if (!is_valid_extra_env_key(eh.handle_env) ||
            has_duplicate_env_key(extra_env_entries, eh.handle_env)) {
          return fail_with(out, FEATHER_SANDBOX_INVALID_ARG, ERROR_INVALID_PARAMETER);
        }
        extra_env_entries.emplace_back(eh.handle_env, std::to_wstring(handle_val));
      }
      if (eh.size_env && eh.size_env[0] != L'\0') {
        if (!is_valid_extra_env_key(eh.size_env) ||
            has_duplicate_env_key(extra_env_entries, eh.size_env)) {
          return fail_with(out, FEATHER_SANDBOX_INVALID_ARG, ERROR_INVALID_PARAMETER);
        }
        extra_env_entries.emplace_back(eh.size_env, std::to_wstring(eh.byte_size));
      }
    }

    for (size_t i = 0; i < options->extra_env_count; ++i) {
      const FeatherEnvPair& ep = options->extra_env[i];
      if (!is_valid_extra_env_key(ep.key) || !ep.value ||
          has_duplicate_env_key(extra_env_entries, ep.key)) {
        return fail_with(out, FEATHER_SANDBOX_INVALID_ARG, ERROR_INVALID_PARAMETER);
      }
      extra_env_entries.emplace_back(ep.key, ep.value);
    }
  }

  // 2. Build restricted low-integrity token when requested.
  Handle restricted_token;
  if (policy->low_integrity_restricted_token) {
    if (!create_low_integrity_restricted_token(restricted_token)) {
      return fail(out, FEATHER_SANDBOX_TOKEN);
    }
  }

  // 3. Create Job Object with kill-on-close, UI limits, optional active-process
  //    limit, and optional memory cap.
  Handle job(CreateJobObjectW(nullptr, nullptr));
  if (!job) return fail(out, FEATHER_SANDBOX_JOB);

  JOBOBJECT_EXTENDED_LIMIT_INFORMATION ext = {};
  ext.BasicLimitInformation.LimitFlags =
      JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
  if (policy->block_child_processes) {
    ext.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
    ext.BasicLimitInformation.ActiveProcessLimit = 1;
  }
  if (policy->has_job_memory_limit) {
    ext.BasicLimitInformation.LimitFlags |=
        JOB_OBJECT_LIMIT_PROCESS_MEMORY | JOB_OBJECT_LIMIT_JOB_MEMORY;
    ext.ProcessMemoryLimit = policy->job_memory_limit_bytes;
    ext.JobMemoryLimit = policy->job_memory_limit_bytes;
  }
  if (!SetInformationJobObject(job.get(), JobObjectExtendedLimitInformation, &ext,
                               sizeof(ext))) {
    return fail(out, FEATHER_SANDBOX_JOB);
  }

  JOBOBJECT_BASIC_UI_RESTRICTIONS ui = {};
  ui.UIRestrictionsClass = JOB_OBJECT_UILIMIT_ALL;
  if (!SetInformationJobObject(job.get(), JobObjectBasicUIRestrictions, &ui, sizeof(ui))) {
    return fail(out, FEATHER_SANDBOX_JOB);
  }

  // 4. AppContainer (zero capabilities) when requested.
  //    - Named: the SID DeriveAppContainerSidFromAppContainerName gives the
  //      name, passed as PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES. Windows
  //      only accepts that for a registered profile (CreateAppContainerProfile);
  //      without one CreateProcess fails with ERROR_FILE_NOT_FOUND.
  //    - Per process: a fresh name (so no two content processes share a SID)
  //      and a lowbox token built here with NtCreateLowBoxToken from the
  //      restricted token, so nothing is registered and nothing is left
  //      behind. That token has no named-object directory: the child cannot
  //      create or open named kernel objects at all.
  const bool named_container = policy->app_container && policy->app_container_name &&
                               policy->app_container_name[0] != L'\0';
  if (policy->less_privileged_app_container && !named_container) {
    return fail_with(out, FEATHER_SANDBOX_INVALID_ARG, ERROR_INVALID_PARAMETER);
  }
  UserenvSid package_sid;
  std::wstring package_sid_text;
  Handle lowbox_token;
  if (policy->app_container) {
    std::wstring name;
    if (named_container) {
      name = policy->app_container_name;
    } else {
      const uint32_t serial = g_launch_counter.fetch_add(1, std::memory_order_relaxed);
      name = L"Feather.Content." + std::to_wstring(GetCurrentProcessId()) + L"." +
             std::to_wstring(serial) + L"." + std::to_wstring(GetTickCount64() & 0xFFFFFFFF);
    }
    DWORD err = 0;
    if (!derive_app_container_sid(name.c_str(), package_sid, err)) {
      return fail_with(out, FEATHER_SANDBOX_APP_CONTAINER, err);
    }
    if (!sid_to_string(package_sid.sid, package_sid_text)) {
      return fail(out, FEATHER_SANDBOX_APP_CONTAINER);
    }
    if (!named_container) {
      HANDLE raw = nullptr;
      if (!create_lowbox_token(restricted_token.get(), package_sid.sid, raw, err)) {
        return fail_with(out, FEATHER_SANDBOX_APP_CONTAINER, err);
      }
      lowbox_token.reset(raw);
    }
  }

  // 5. Private window station + desktop when requested.
  PrivateDesktop desktop;
  if (policy->alternate_desktop) {
    DWORD err = 0;
    if (!create_private_desktop(package_sid_text, desktop, err)) {
      return fail_with(out, FEATHER_SANDBOX_DESKTOP, err);
    }
  }

  // 6. Assemble STARTUPINFOEXW attribute list. All attribute value variables
  //    stay live in this stack frame until after CreateProcess* and ~AttrList.
  DWORD64 mitigation_policy[2] = {0, 0};
  if (policy->prohibit_dynamic_code) {
    mitigation_policy[0] |= PROCESS_CREATION_MITIGATION_POLICY_PROHIBIT_DYNAMIC_CODE_ALWAYS_ON;
  }
  if (policy->strict_handle_checks) {
    mitigation_policy[0] |= PROCESS_CREATION_MITIGATION_POLICY_STRICT_HANDLE_CHECKS_ALWAYS_ON;
  }
  if (policy->disable_extension_points) {
    mitigation_policy[0] |=
        PROCESS_CREATION_MITIGATION_POLICY_EXTENSION_POINT_DISABLE_ALWAYS_ON;
  }
  if (policy->block_non_microsoft_binaries) {
    mitigation_policy[0] |=
        PROCESS_CREATION_MITIGATION_POLICY_BLOCK_NON_MICROSOFT_BINARIES_ALWAYS_ON;
  }
  if (policy->win32k_lockdown) {
    mitigation_policy[0] |=
        PROCESS_CREATION_MITIGATION_POLICY_WIN32K_SYSTEM_CALL_DISABLE_ALWAYS_ON;
  }
  if (policy->image_load_restrictions) {
    mitigation_policy[0] |= PROCESS_CREATION_MITIGATION_POLICY_IMAGE_LOAD_NO_REMOTE_ALWAYS_ON |
                            PROCESS_CREATION_MITIGATION_POLICY_IMAGE_LOAD_NO_LOW_LABEL_ALWAYS_ON |
                            PROCESS_CREATION_MITIGATION_POLICY_IMAGE_LOAD_PREFER_SYSTEM32_ALWAYS_ON;
  }
  if (policy->disable_non_system_fonts) {
    mitigation_policy[0] |= PROCESS_CREATION_MITIGATION_POLICY_FONT_DISABLE_ALWAYS_ON;
  }
  if (policy->control_flow_guard) {
    mitigation_policy[0] |= PROCESS_CREATION_MITIGATION_POLICY_CONTROL_FLOW_GUARD_ALWAYS_ON;
  }
  if (policy->aslr_and_heap_hardening) {
    mitigation_policy[0] |= PROCESS_CREATION_MITIGATION_POLICY_HEAP_TERMINATE_ALWAYS_ON |
                            PROCESS_CREATION_MITIGATION_POLICY_BOTTOM_UP_ASLR_ALWAYS_ON |
                            PROCESS_CREATION_MITIGATION_POLICY_HIGH_ENTROPY_ASLR_ALWAYS_ON |
                            PROCESS_CREATION_MITIGATION_POLICY_FORCE_RELOCATE_IMAGES_ALWAYS_ON;
  }
  if (policy->cet_shadow_stacks) {
    mitigation_policy[1] |= PROCESS_CREATION_MITIGATION_POLICY2_CET_USER_SHADOW_STACKS_ALWAYS_ON;
  }
  const bool has_mitigations = mitigation_policy[0] != 0 || mitigation_policy[1] != 0;
  // The two-word form is only needed (and only accepted by older systems)
  // when a POLICY2 flag is set.
  const SIZE_T mitigation_size =
      mitigation_policy[1] != 0 ? sizeof(mitigation_policy) : sizeof(mitigation_policy[0]);

  DWORD child_process_policy = PROCESS_CREATION_CHILD_PROCESS_RESTRICTED;
  DWORD all_app_packages_policy = PROCESS_CREATION_ALL_APPLICATION_PACKAGES_OPT_OUT;
  SECURITY_CAPABILITIES capabilities = {};
  capabilities.AppContainerSid = package_sid.sid;
  capabilities.Capabilities = nullptr;
  capabilities.CapabilityCount = 0;
  capabilities.Reserved = 0;

  DWORD attr_count = 1;  // PROC_THREAD_ATTRIBUTE_HANDLE_LIST
  if (has_mitigations) ++attr_count;
  if (policy->block_child_processes) ++attr_count;
  if (named_container) ++attr_count;
  if (policy->less_privileged_app_container) ++attr_count;

  AttrList attrs;
  if (!attrs.init(attr_count)) {
    return fail(out, FEATHER_SANDBOX_ATTRIBUTES);
  }

  if (!UpdateProcThreadAttribute(attrs.list, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                                 inherit_handles.data(),
                                 inherit_handles.size() * sizeof(HANDLE), nullptr,
                                 nullptr)) {
    return fail(out, FEATHER_SANDBOX_ATTRIBUTES);
  }

  if (has_mitigations) {
    if (!UpdateProcThreadAttribute(attrs.list, 0, PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY,
                                   mitigation_policy, mitigation_size, nullptr, nullptr)) {
      return fail(out, FEATHER_SANDBOX_ATTRIBUTES);
    }
  }

  if (policy->block_child_processes) {
    if (!UpdateProcThreadAttribute(attrs.list, 0,
                                   PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY,
                                   &child_process_policy, sizeof(child_process_policy),
                                   nullptr, nullptr)) {
      return fail(out, FEATHER_SANDBOX_ATTRIBUTES);
    }
  }

  if (named_container) {
    if (!UpdateProcThreadAttribute(attrs.list, 0, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
                                   &capabilities, sizeof(capabilities), nullptr, nullptr)) {
      return fail(out, FEATHER_SANDBOX_ATTRIBUTES);
    }
  }

  if (policy->less_privileged_app_container) {
    if (!UpdateProcThreadAttribute(attrs.list, 0,
                                   PROC_THREAD_ATTRIBUTE_ALL_APPLICATION_PACKAGES_POLICY,
                                   &all_app_packages_policy, sizeof(all_app_packages_policy),
                                   nullptr, nullptr)) {
      return fail(out, FEATHER_SANDBOX_ATTRIBUTES);
    }
  }

  // 7. Build child environment block with the exact inherited pipe and extra handle values.
  std::vector<wchar_t> env_block;
  if (!build_child_environment(p2c_read.get(), c2p_write.get(), extra_env_entries, env_block)) {
    return fail(out, FEATHER_SANDBOX_SPAWN);
  }

  // Copy command line into a mutable buffer as required by CreateProcess*W.
  std::vector<wchar_t> cmd_buf;
  wchar_t* cmd_ptr = nullptr;
  if (command_line && command_line[0] != L'\0') {
    const size_t cmd_len = std::wcslen(command_line);
    cmd_buf.assign(command_line, command_line + cmd_len + 1);
    cmd_ptr = cmd_buf.data();
  }

  STARTUPINFOEXW siex = {};
  siex.StartupInfo.cb = sizeof(siex);
  siex.lpAttributeList = attrs.list;
  std::vector<wchar_t> desktop_buf;
  if (!desktop.full_name.empty()) {
    desktop_buf.assign(desktop.full_name.begin(), desktop.full_name.end());
    desktop_buf.push_back(L'\0');
    siex.StartupInfo.lpDesktop = desktop_buf.data();
  }

  PROCESS_INFORMATION pi = {};
  // DETACHED_PROCESS prevents Windows from attaching to the parent's console
  // or spawning conhost.exe (which would be blocked by NoChildProcessCreation
  // and Job ActiveProcessLimit = 1 during kernelbase.dll startup).
  const DWORD flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED | DETACHED_PROCESS |
                      CREATE_UNICODE_ENVIRONMENT;

  BOOL created = FALSE;
  const HANDLE launch_token = lowbox_token ? lowbox_token.get() : restricted_token.get();
  if (is_valid_handle(launch_token)) {
    created = CreateProcessAsUserW(launch_token, exe_path, cmd_ptr, nullptr,
                                   nullptr, TRUE, flags, env_block.data(), nullptr,
                                   &siex.StartupInfo, &pi);
  } else {
    created = CreateProcessW(exe_path, cmd_ptr, nullptr, nullptr, TRUE, flags,
                             env_block.data(), nullptr, &siex.StartupInfo, &pi);
  }
  if (!created) {
    return fail(out, FEATHER_SANDBOX_SPAWN);
  }

  Handle child_process(pi.hProcess);
  Handle child_thread(pi.hThread);
  SuspendedProcessGuard kill_on_fail(child_process.get());

  // 8. Bind the suspended process to the Job Object BEFORE resuming execution.
  if (!AssignProcessToJobObject(job.get(), child_process.get())) {
    return fail(out, FEATHER_SANDBOX_ASSIGN_JOB);
  }

  // Allocate the native process box BEFORE resuming so OOM cannot orphan a
  // running child.
  auto* boxed = new (std::nothrow) FeatherSandboxProcess();
  if (!boxed) {
    return fail_with(out, FEATHER_SANDBOX_MEMORY, ERROR_NOT_ENOUGH_MEMORY);
  }

  if (ResumeThread(child_thread.get()) == static_cast<DWORD>(-1)) {
    delete boxed;
    return fail(out, FEATHER_SANDBOX_RESUME);
  }

  // Commit ownership; local RAII guards close `child_thread`, `p2c_read`,
  // `c2p_write`, `restricted_token`, and `attrs`.
  kill_on_fail.disarm();
  copy_text(out->app_container_sid, package_sid_text.c_str());
  copy_text(out->desktop, desktop.full_name.c_str());
  boxed->desktop = std::move(desktop);
  boxed->process = std::move(child_process);
  boxed->job = std::move(job);
  boxed->pid = pi.dwProcessId;

  out->stage = FEATHER_SANDBOX_OK;
  out->error = 0;
  out->pid = pi.dwProcessId;
  out->process = boxed;
  out->ipc_read = c2p_read.release();
  out->ipc_write = p2c_write.release();
  out->inherited_handle_count = static_cast<uint32_t>(inherited_handle_values.size());
  for (size_t i = 0; i < inherited_handle_values.size(); ++i) {
    out->inherited_handles[i] = inherited_handle_values[i];
  }
  return 1;
}

// Fills the token-derived fields of a probe: AppContainer SID, enabled group
// count, and privilege count.
void probe_token(FeatherSecurityProbe* out) {
  Handle token;
  if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, token.put())) return;

  DWORD is_app_container = 0;
  DWORD returned = 0;
  if (GetTokenInformation(token.get(), TokenIsAppContainer, &is_app_container,
                          sizeof(is_app_container), &returned)) {
    out->is_app_container = is_app_container ? 1 : 0;
  }

  auto query = [&](TOKEN_INFORMATION_CLASS cls, std::vector<uint64_t>& buf) -> bool {
    DWORD needed = 0;
    GetTokenInformation(token.get(), cls, nullptr, 0, &needed);
    if (GetLastError() != ERROR_INSUFFICIENT_BUFFER || needed == 0) return false;
    buf.assign((needed + sizeof(uint64_t) - 1) / sizeof(uint64_t), 0);
    return GetTokenInformation(token.get(), cls, buf.data(), needed, &needed) != FALSE;
  };

  std::vector<uint64_t> buf;
  if (out->is_app_container && query(TokenAppContainerSid, buf)) {
    const auto* ac = reinterpret_cast<const TOKEN_APPCONTAINER_INFORMATION*>(buf.data());
    std::wstring text;
    if (ac->TokenAppContainer && sid_to_string(ac->TokenAppContainer, text)) {
      copy_text(out->app_container_sid, text.c_str());
    }
  }
  if (query(TokenGroups, buf)) {
    const auto* groups = reinterpret_cast<const TOKEN_GROUPS*>(buf.data());
    uint32_t enabled = 0;
    for (DWORD i = 0; i < groups->GroupCount; ++i) {
      const DWORD attrs = groups->Groups[i].Attributes;
      if ((attrs & SE_GROUP_ENABLED) && !(attrs & SE_GROUP_USE_FOR_DENY_ONLY) &&
          !(attrs & SE_GROUP_INTEGRITY)) {
        ++enabled;
      }
    }
    out->enabled_group_count = enabled;
  }
  if (query(TokenPrivileges, buf)) {
    const auto* privs = reinterpret_cast<const TOKEN_PRIVILEGES*>(buf.data());
    out->privilege_count = privs->PrivilegeCount;
  }
}

}  // namespace

extern "C" int feather_sandbox_spawn_ex(const wchar_t* exe_path,
                                        const wchar_t* command_line,
                                        const FeatherSandboxPolicy* policy,
                                        const FeatherSandboxSpawnOptions* options,
                                        FeatherSandboxSpawnResult* out) {
  if (!out) return 0;
  *out = {};
  try {
    return spawn_impl(exe_path, command_line, policy, options, out);
  } catch (const std::bad_alloc&) {
    return fail_with(out, FEATHER_SANDBOX_MEMORY, ERROR_NOT_ENOUGH_MEMORY);
  } catch (...) {
    return fail_with(out, FEATHER_SANDBOX_MEMORY, ERROR_UNHANDLED_EXCEPTION);
  }
}

extern "C" int feather_sandbox_spawn(const wchar_t* exe_path,
                                     const wchar_t* command_line,
                                     const FeatherSandboxPolicy* policy,
                                     FeatherSandboxSpawnResult* out) {
  return feather_sandbox_spawn_ex(exe_path, command_line, policy, nullptr, out);
}

extern "C" void feather_sandbox_process_destroy(void* raw) {
  if (!raw) return;
  auto* proc = static_cast<FeatherSandboxProcess*>(raw);
  // Closing the Job Object triggers JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE in the
  // kernel, guaranteeing the child cannot outlive its controller.
  proc->job.reset();
  if (proc->process) {
    if (WaitForSingleObject(proc->process.get(), 5000) == WAIT_TIMEOUT) {
      TerminateProcess(proc->process.get(), 1);
      WaitForSingleObject(proc->process.get(), 2000);
    }
    proc->process.reset();
  }
  delete proc;
}

extern "C" int feather_sandbox_process_wait(void* raw,
                                            uint32_t timeout_ms,
                                            uint32_t* out_exit_code,
                                            uint32_t* out_error) {
  if (out_exit_code) *out_exit_code = 0;
  if (out_error) *out_error = 0;
  if (!raw) {
    if (out_error) *out_error = ERROR_INVALID_PARAMETER;
    return -1;
  }
  auto* proc = static_cast<FeatherSandboxProcess*>(raw);
  if (!proc->process) {
    if (out_error) *out_error = ERROR_INVALID_HANDLE;
    return -1;
  }
  const DWORD wait = WaitForSingleObject(proc->process.get(), timeout_ms);
  if (wait == WAIT_TIMEOUT) {
    return 0;
  }
  if (wait != WAIT_OBJECT_0) {
    if (out_error) *out_error = GetLastError();
    return -1;
  }
  DWORD code = 0;
  if (!GetExitCodeProcess(proc->process.get(), &code)) {
    if (out_error) *out_error = GetLastError();
    return -1;
  }
  if (out_exit_code) *out_exit_code = code;
  return 1;
}

extern "C" int feather_sandbox_process_kill(void* raw, uint32_t* out_error) {
  if (out_error) *out_error = 0;
  if (!raw) {
    if (out_error) *out_error = ERROR_INVALID_PARAMETER;
    return 0;
  }
  auto* proc = static_cast<FeatherSandboxProcess*>(raw);
  if (proc->job) {
    if (!TerminateJobObject(proc->job.get(), 1)) {
      if (out_error) *out_error = GetLastError();
      return 0;
    }
  } else if (proc->process) {
    if (!TerminateProcess(proc->process.get(), 1)) {
      if (out_error) *out_error = GetLastError();
      return 0;
    }
  }
  if (proc->process) {
    WaitForSingleObject(proc->process.get(), 5000);
  }
  return 1;
}

extern "C" int feather_sandbox_process_memory(void* raw, FeatherProcessMemory* out) {
  if (!raw || !out) return 0;
  *out = {};
  auto* proc = static_cast<FeatherSandboxProcess*>(raw);
  if (!proc->process) return 0;

  PROCESS_MEMORY_COUNTERS_EX pmc = {};
  pmc.cb = sizeof(pmc);
  if (!GetProcessMemoryInfo(proc->process.get(),
                            reinterpret_cast<PROCESS_MEMORY_COUNTERS*>(&pmc),
                            sizeof(pmc))) {
    return 0;
  }
  out->private_bytes = pmc.PrivateUsage;
  out->peak_private_bytes = pmc.PeakPagefileUsage;
  out->working_set_bytes = pmc.WorkingSetSize;
  out->peak_working_set_bytes = pmc.PeakWorkingSetSize;

  if (proc->job) {
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION info = {};
    DWORD returned = 0;
    if (QueryInformationJobObject(proc->job.get(), JobObjectExtendedLimitInformation, &info,
                                  sizeof(info), &returned)) {
      if (info.PeakProcessMemoryUsed > out->peak_private_bytes) {
        out->peak_private_bytes = info.PeakProcessMemoryUsed;
      }
    }
  }
  return 1;
}

extern "C" int feather_sandbox_pid_is_alive(uint32_t pid) {
  if (pid == 0) return 0;
  Handle proc(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, FALSE, pid));
  if (!proc) return 0;
  return WaitForSingleObject(proc.get(), 0) == WAIT_TIMEOUT ? 1 : 0;
}

extern "C" int feather_sandbox_try_virtual_alloc_rwx(uint32_t* out_error) {
  if (out_error) *out_error = 0;
  SetLastError(0);
  void* mem = VirtualAlloc(nullptr, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE);
  if (mem != nullptr) {
    VirtualFree(mem, 0, MEM_RELEASE);
    return 1;
  }
  if (out_error) *out_error = GetLastError();
  return 0;
}

extern "C" int feather_sandbox_try_virtual_protect_rx(uint32_t* out_error) {
  if (out_error) *out_error = 0;
  void* mem = VirtualAlloc(nullptr, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
  if (mem == nullptr) {
    if (out_error) *out_error = GetLastError();
    return 0;
  }
  DWORD old_protect = 0;
  SetLastError(0);
  const BOOL ok = VirtualProtect(mem, 4096, PAGE_EXECUTE_READ, &old_protect);
  const DWORD err = ok ? 0 : GetLastError();
  VirtualFree(mem, 0, MEM_RELEASE);
  if (out_error) *out_error = err;
  return ok ? 1 : 0;
}

extern "C" int feather_sandbox_try_spawn_child(const wchar_t* exe_path,
                                               const wchar_t* command_line,
                                               uint32_t* out_error) {
  if (out_error) *out_error = 0;
  if (!exe_path || exe_path[0] == L'\0') {
    if (out_error) *out_error = ERROR_INVALID_PARAMETER;
    return 0;
  }
  try {
    std::vector<wchar_t> cmd_buf;
    wchar_t* cmd_ptr = nullptr;
    if (command_line && command_line[0] != L'\0') {
      const size_t len = std::wcslen(command_line);
      cmd_buf.assign(command_line, command_line + len + 1);
      cmd_ptr = cmd_buf.data();
    }
    STARTUPINFOW si = {};
    si.cb = sizeof(si);
    PROCESS_INFORMATION pi = {};
    SetLastError(0);
    const BOOL ok = CreateProcessW(exe_path, cmd_ptr, nullptr, nullptr, FALSE,
                                   CREATE_NO_WINDOW | CREATE_SUSPENDED, nullptr, nullptr,
                                   &si, &pi);
    if (!ok) {
      if (out_error) *out_error = GetLastError();
      return 0;
    }
    Handle proc(pi.hProcess);
    Handle thread(pi.hThread);
    TerminateProcess(proc.get(), 1);
    WaitForSingleObject(proc.get(), 2000);
    return 1;
  } catch (...) {
    if (out_error) *out_error = ERROR_NOT_ENOUGH_MEMORY;
    return 0;
  }
}

extern "C" void feather_sandbox_probe_current(FeatherSecurityProbe* out) {
  if (!out) return;
  *out = {};

  const HANDLE self = GetCurrentProcess();

  PROCESS_MITIGATION_DYNAMIC_CODE_POLICY dcp = {};
  if (GetProcessMitigationPolicy(self, ProcessDynamicCodePolicy, &dcp, sizeof(dcp))) {
    out->acg_policy_enabled = dcp.ProhibitDynamicCode ? 1 : 0;
  }

  uint32_t rwx_err = 0;
  const int rwx_ok = feather_sandbox_try_virtual_alloc_rwx(&rwx_err);
  out->acg_rwx_blocked = (rwx_ok == 0 && rwx_err == ERROR_DYNAMIC_CODE_BLOCKED) ? 1 : 0;
  out->acg_error_code = rwx_err;

  BOOL in_job = FALSE;
  if (IsProcessInJob(self, nullptr, &in_job)) {
    out->in_job = in_job ? 1 : 0;
  }

  PROCESS_MITIGATION_CHILD_PROCESS_POLICY cpp = {};
  if (GetProcessMitigationPolicy(self, ProcessChildProcessPolicy, &cpp, sizeof(cpp))) {
    out->child_process_restricted = cpp.NoChildProcessCreation ? 1 : 0;
  }

  PROCESS_MITIGATION_STRICT_HANDLE_CHECK_POLICY shcp = {};
  if (GetProcessMitigationPolicy(self, ProcessStrictHandleCheckPolicy, &shcp,
                                 sizeof(shcp))) {
    out->strict_handle_checks = shcp.RaiseExceptionOnInvalidHandleReference ? 1 : 0;
  }

  PROCESS_MITIGATION_EXTENSION_POINT_DISABLE_POLICY epdp = {};
  if (GetProcessMitigationPolicy(self, ProcessExtensionPointDisablePolicy, &epdp,
                                 sizeof(epdp))) {
    out->extension_points_disabled = epdp.DisableExtensionPoints ? 1 : 0;
  }

  PROCESS_MITIGATION_BINARY_SIGNATURE_POLICY bsp = {};
  if (GetProcessMitigationPolicy(self, ProcessSignaturePolicy, &bsp, sizeof(bsp))) {
    out->microsoft_signed_only = bsp.MicrosoftSignedOnly ? 1 : 0;
  }

  PROCESS_MITIGATION_SYSTEM_CALL_DISABLE_POLICY scdp = {};
  if (GetProcessMitigationPolicy(self, ProcessSystemCallDisablePolicy, &scdp, sizeof(scdp))) {
    out->win32k_disabled = scdp.DisallowWin32kSystemCalls ? 1 : 0;
  }

  PROCESS_MITIGATION_IMAGE_LOAD_POLICY ilp = {};
  if (GetProcessMitigationPolicy(self, ProcessImageLoadPolicy, &ilp, sizeof(ilp))) {
    out->image_load_no_remote = ilp.NoRemoteImages ? 1 : 0;
    out->image_load_no_low_label = ilp.NoLowMandatoryLabelImages ? 1 : 0;
    out->image_load_prefer_system32 = ilp.PreferSystem32Images ? 1 : 0;
  }

  PROCESS_MITIGATION_FONT_DISABLE_POLICY fdp = {};
  if (GetProcessMitigationPolicy(self, ProcessFontDisablePolicy, &fdp, sizeof(fdp))) {
    out->non_system_fonts_disabled = fdp.DisableNonSystemFonts ? 1 : 0;
  }

  PROCESS_MITIGATION_CONTROL_FLOW_GUARD_POLICY cfgp = {};
  if (GetProcessMitigationPolicy(self, ProcessControlFlowGuardPolicy, &cfgp, sizeof(cfgp))) {
    out->control_flow_guard = cfgp.EnableControlFlowGuard ? 1 : 0;
  }

  PROCESS_MITIGATION_USER_SHADOW_STACK_POLICY ussp = {};
  if (GetProcessMitigationPolicy(self, ProcessUserShadowStackPolicy, &ussp, sizeof(ussp))) {
    out->cet_shadow_stacks = ussp.EnableUserShadowStack ? 1 : 0;
  }

  PROCESS_MITIGATION_ASLR_POLICY aslr = {};
  if (GetProcessMitigationPolicy(self, ProcessASLRPolicy, &aslr, sizeof(aslr))) {
    out->bottom_up_aslr = aslr.EnableBottomUpRandomization ? 1 : 0;
    out->high_entropy_aslr = aslr.EnableHighEntropy ? 1 : 0;
    out->force_relocate_images = aslr.EnableForceRelocateImages ? 1 : 0;
  }

  STARTUPINFOW si = {};
  si.cb = sizeof(si);
  GetStartupInfoW(&si);
  copy_text(out->desktop, si.lpDesktop);

  try {
    out->integrity_rid = query_current_integrity_rid();
    probe_token(out);
  } catch (...) {
    out->integrity_rid = 0;
  }
}

extern "C" int feather_sandbox_try_open_process(uint32_t pid,
                                                uint32_t access,
                                                uint32_t* out_error) {
  if (out_error) *out_error = 0;
  SetLastError(0);
  Handle proc(OpenProcess(access, FALSE, pid));
  if (!proc) {
    if (out_error) *out_error = GetLastError();
    return 0;
  }
  return 1;
}

extern "C" int feather_sandbox_try_open_window_station(const wchar_t* name,
                                                       uint32_t* out_error) {
  if (out_error) *out_error = 0;
  if (!name) {
    if (out_error) *out_error = ERROR_INVALID_PARAMETER;
    return 0;
  }
  const User32Api& api = user32_api();
  if (!api.ok) {
    if (out_error) *out_error = api.load_error;
    return -1;
  }
  SetLastError(0);
  HWINSTA ws = api.open_window_station(name, FALSE, WINSTA_ENUMDESKTOPS | WINSTA_READATTRIBUTES);
  if (!ws) {
    if (out_error) *out_error = GetLastError();
    return 0;
  }
  api.close_window_station(ws);
  return 1;
}

extern "C" int feather_sandbox_try_find_window(const wchar_t* class_name, uint32_t* out_error) {
  if (out_error) *out_error = 0;
  const User32Api& api = user32_api();
  if (!api.ok) {
    if (out_error) *out_error = api.load_error;
    return -1;
  }
  SetLastError(0);
  HWND hwnd = api.find_window(class_name, nullptr);
  if (!hwnd) {
    if (out_error) *out_error = GetLastError();
    return 0;
  }
  return 1;
}

extern "C" int feather_sandbox_thread_desktop_name(wchar_t* name_out, uint32_t* out_error) {
  if (out_error) *out_error = 0;
  if (!name_out) {
    if (out_error) *out_error = ERROR_INVALID_PARAMETER;
    return 0;
  }
  name_out[0] = L'\0';
  const User32Api& api = user32_api();
  if (!api.ok) {
    if (out_error) *out_error = api.load_error;
    return -1;
  }
  SetLastError(0);
  HDESK desk = api.get_thread_desktop(GetCurrentThreadId());
  if (!desk) {
    if (out_error) *out_error = GetLastError();
    return 0;
  }
  wchar_t name[FEATHER_SANDBOX_TEXT_CAP] = {};
  DWORD needed = 0;
  if (!api.get_user_object_information(desk, UOI_NAME, name,
                                       sizeof(name) - sizeof(wchar_t), &needed)) {
    if (out_error) *out_error = GetLastError();
    return 0;
  }
  copy_text(name_out, name);
  return 1;
}

extern "C" int feather_sandbox_grant_read(const wchar_t* path,
                                          const wchar_t* sid_string,
                                          uint32_t* out_error) {
  if (out_error) *out_error = 0;
  if (!path || !sid_string) {
    if (out_error) *out_error = ERROR_INVALID_PARAMETER;
    return 0;
  }
  LocalGuard sid_guard;
  PSID sid = nullptr;
  if (!ConvertStringSidToSidW(sid_string, &sid)) {
    if (out_error) *out_error = GetLastError();
    return 0;
  }
  sid_guard.p = sid;

  LocalGuard sd_guard;
  PACL old_dacl = nullptr;
  PSECURITY_DESCRIPTOR sd = nullptr;
  DWORD rc = GetNamedSecurityInfoW(path, SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, nullptr,
                                   nullptr, &old_dacl, nullptr, &sd);
  if (rc != ERROR_SUCCESS) {
    if (out_error) *out_error = rc;
    return 0;
  }
  sd_guard.p = sd;

  EXPLICIT_ACCESS_W ea = {};
  ea.grfAccessPermissions = FILE_GENERIC_READ;
  ea.grfAccessMode = GRANT_ACCESS;
  ea.grfInheritance = NO_INHERITANCE;
  ea.Trustee.TrusteeForm = TRUSTEE_IS_SID;
  ea.Trustee.TrusteeType = TRUSTEE_IS_WELL_KNOWN_GROUP;
  ea.Trustee.ptstrName = static_cast<LPWSTR>(sid);

  LocalGuard acl_guard;
  PACL new_dacl = nullptr;
  rc = SetEntriesInAclW(1, &ea, old_dacl, &new_dacl);
  if (rc != ERROR_SUCCESS) {
    if (out_error) *out_error = rc;
    return 0;
  }
  acl_guard.p = new_dacl;

  std::wstring path_copy(path);
  rc = SetNamedSecurityInfoW(path_copy.data(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION,
                             nullptr, nullptr, new_dacl, nullptr);
  if (rc != ERROR_SUCCESS) {
    if (out_error) *out_error = rc;
    return 0;
  }
  return 1;
}

extern "C" int feather_sandbox_app_container_sid(const wchar_t* name,
                                                 wchar_t* sid_out,
                                                 uint32_t* out_error) {
  if (out_error) *out_error = 0;
  if (sid_out) sid_out[0] = L'\0';
  if (!name || name[0] == L'\0' || !sid_out) {
    if (out_error) *out_error = ERROR_INVALID_PARAMETER;
    return 0;
  }
  try {
    UserenvSid sid;
    DWORD err = 0;
    if (!derive_app_container_sid(name, sid, err)) {
      if (out_error) *out_error = err;
      return 0;
    }
    std::wstring text;
    if (!sid_to_string(sid.sid, text)) {
      if (out_error) *out_error = GetLastError();
      return 0;
    }
    copy_text(sid_out, text.c_str());
    return 1;
  } catch (...) {
    if (out_error) *out_error = ERROR_NOT_ENOUGH_MEMORY;
    return 0;
  }
}

extern "C" int feather_sandbox_app_container_profile_create(const wchar_t* name,
                                                            const wchar_t* display_name,
                                                            const wchar_t* description,
                                                            wchar_t* sid_out,
                                                            uint32_t* out_error) {
  if (out_error) *out_error = 0;
  if (sid_out) sid_out[0] = L'\0';
  if (!name || name[0] == L'\0' || !display_name || !description || !sid_out) {
    if (out_error) *out_error = ERROR_INVALID_PARAMETER;
    return 0;
  }
  try {
    DWORD err = 0;
    auto create = system_fn<CreateAppContainerProfileFn>(L"userenv.dll",
                                                         "CreateAppContainerProfile", &err);
    if (!create) {
      if (out_error) *out_error = err;
      return 0;
    }
    UserenvSid sid;
    const HRESULT hr = create(name, display_name, description, nullptr, 0, &sid.sid);
    int status = 1;
    if (hr == HRESULT_FROM_WIN32(ERROR_ALREADY_EXISTS)) {
      sid.sid = nullptr;
      status = 2;
      if (!derive_app_container_sid(name, sid, err)) {
        if (out_error) *out_error = err;
        return 0;
      }
    } else if (FAILED(hr)) {
      sid.sid = nullptr;
      if (out_error) *out_error = static_cast<uint32_t>(hr);
      return 0;
    }
    std::wstring text;
    if (!sid_to_string(sid.sid, text)) {
      if (out_error) *out_error = GetLastError();
      return 0;
    }
    copy_text(sid_out, text.c_str());
    return status;
  } catch (...) {
    if (out_error) *out_error = ERROR_NOT_ENOUGH_MEMORY;
    return 0;
  }
}

extern "C" int feather_sandbox_app_container_profile_delete(const wchar_t* name,
                                                            uint32_t* out_error) {
  if (out_error) *out_error = 0;
  if (!name || name[0] == L'\0') {
    if (out_error) *out_error = ERROR_INVALID_PARAMETER;
    return 0;
  }
  DWORD err = 0;
  auto remove = system_fn<DeleteAppContainerProfileFn>(L"userenv.dll",
                                                       "DeleteAppContainerProfile", &err);
  if (!remove) {
    if (out_error) *out_error = err;
    return 0;
  }
  const HRESULT hr = remove(name);
  if (FAILED(hr) && hr != HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND) &&
      hr != HRESULT_FROM_WIN32(ERROR_NOT_FOUND)) {
    if (out_error) *out_error = static_cast<uint32_t>(hr);
    return 0;
  }
  return 1;
}

extern "C" int feather_sandbox_pipe_pair(void** a_read,
                                         void** a_write,
                                         void** b_read,
                                         void** b_write,
                                         uint32_t* out_error) {
  if (out_error) *out_error = 0;
  if (!a_read || !a_write || !b_read || !b_write) {
    if (out_error) *out_error = ERROR_INVALID_PARAMETER;
    return 0;
  }
  *a_read = nullptr;
  *a_write = nullptr;
  *b_read = nullptr;
  *b_write = nullptr;

  Handle p1_r;
  Handle p1_w;
  Handle p2_r;
  Handle p2_w;
  if (!create_anonymous_pipe(p1_r, p1_w) || !create_anonymous_pipe(p2_r, p2_w)) {
    if (out_error) *out_error = GetLastError();
    return 0;
  }
  // Endpoint A reads p2_r, writes p1_w; Endpoint B reads p1_r, writes p2_w.
  *a_read = p2_r.release();
  *a_write = p1_w.release();
  *b_read = p1_r.release();
  *b_write = p2_w.release();
  return 1;
}

extern "C" int feather_sandbox_validate_pipe_handle(void* raw_handle, uint32_t* out_error) {
  if (out_error) *out_error = 0;
  HANDLE h = static_cast<HANDLE>(raw_handle);
  if (!is_valid_handle(h)) {
    if (out_error) *out_error = ERROR_INVALID_HANDLE;
    return 0;
  }
  SetLastError(0);
  const DWORD ftype = GetFileType(h);
  if (ftype == FILE_TYPE_UNKNOWN && GetLastError() != NO_ERROR) {
    if (out_error) *out_error = GetLastError();
    return 0;
  }
  if (ftype != FILE_TYPE_PIPE) {
    if (out_error) *out_error = ERROR_INVALID_HANDLE;
    return 0;
  }
  SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0);
  return 1;
}

extern "C" int feather_sandbox_pipe_read_exact(void* raw_handle,
                                               uint8_t* buf,
                                               size_t len,
                                               uint32_t* out_error) {
  if (out_error) *out_error = 0;
  HANDLE h = static_cast<HANDLE>(raw_handle);
  if (!is_valid_handle(h)) {
    if (out_error) *out_error = ERROR_INVALID_HANDLE;
    return FEATHER_IPC_INVALID_HANDLE;
  }
  if (len == 0) return FEATHER_IPC_OK;
  if (!buf) {
    if (out_error) *out_error = ERROR_INVALID_PARAMETER;
    return FEATHER_IPC_IO_ERROR;
  }

  size_t offset = 0;
  while (offset < len) {
    const size_t remaining = len - offset;
    const DWORD chunk =
        static_cast<DWORD>(remaining > kPipeChunkSize ? kPipeChunkSize : remaining);
    DWORD got = 0;
    if (!ReadFile(h, buf + offset, chunk, &got, nullptr)) {
      const DWORD err = GetLastError();
      if (err == ERROR_BROKEN_PIPE || err == ERROR_PIPE_NOT_CONNECTED) {
        return offset == 0 ? FEATHER_IPC_EOF : FEATHER_IPC_PARTIAL_EOF;
      }
      if (out_error) *out_error = err;
      return FEATHER_IPC_IO_ERROR;
    }
    if (got == 0) {
      return offset == 0 ? FEATHER_IPC_EOF : FEATHER_IPC_PARTIAL_EOF;
    }
    offset += got;
  }
  return FEATHER_IPC_OK;
}

extern "C" int feather_sandbox_pipe_write_exact(void* raw_handle,
                                                const uint8_t* buf,
                                                size_t len,
                                                uint32_t* out_error) {
  if (out_error) *out_error = 0;
  HANDLE h = static_cast<HANDLE>(raw_handle);
  if (!is_valid_handle(h)) {
    if (out_error) *out_error = ERROR_INVALID_HANDLE;
    return FEATHER_IPC_INVALID_HANDLE;
  }
  if (len == 0) return FEATHER_IPC_OK;
  if (!buf) {
    if (out_error) *out_error = ERROR_INVALID_PARAMETER;
    return FEATHER_IPC_IO_ERROR;
  }

  size_t offset = 0;
  while (offset < len) {
    const size_t remaining = len - offset;
    const DWORD chunk =
        static_cast<DWORD>(remaining > kPipeChunkSize ? kPipeChunkSize : remaining);
    DWORD written = 0;
    if (!WriteFile(h, buf + offset, chunk, &written, nullptr)) {
      const DWORD err = GetLastError();
      if (err == ERROR_BROKEN_PIPE || err == ERROR_NO_DATA ||
          err == ERROR_PIPE_NOT_CONNECTED) {
        return FEATHER_IPC_EOF;
      }
      if (out_error) *out_error = err;
      return FEATHER_IPC_IO_ERROR;
    }
    if (written == 0) {
      if (out_error) *out_error = ERROR_WRITE_FAULT;
      return FEATHER_IPC_IO_ERROR;
    }
    offset += written;
  }
  return FEATHER_IPC_OK;
}

extern "C" void feather_sandbox_handle_close(void* raw_handle) {
  HANDLE h = static_cast<HANDLE>(raw_handle);
  if (is_valid_handle(h)) {
    CloseHandle(h);
  }
}

extern "C" int feather_sandbox_shm_create(size_t size,
                                          FeatherShmMapping* out,
                                          uint32_t* out_error) {
  if (out_error) *out_error = 0;
  if (!out) {
    if (out_error) *out_error = ERROR_INVALID_PARAMETER;
    return FEATHER_SHM_INVALID_ARG;
  }
  *out = {};
  if (size == 0 || size > FEATHER_SANDBOX_MAX_SHM_BYTES) {
    if (out_error) *out_error = ERROR_INVALID_PARAMETER;
    return FEATHER_SHM_INVALID_ARG;
  }

  SECURITY_ATTRIBUTES sa = {};
  sa.nLength = sizeof(sa);
  sa.lpSecurityDescriptor = nullptr;
  sa.bInheritHandle = FALSE;

  const uint64_t size64 = static_cast<uint64_t>(size);
  const DWORD hi = static_cast<DWORD>(size64 >> 32);
  const DWORD lo = static_cast<DWORD>(size64 & 0xFFFFFFFFu);

  SetLastError(0);
  Handle section(CreateFileMappingW(INVALID_HANDLE_VALUE, &sa, PAGE_READWRITE, hi, lo, nullptr));
  if (!section) {
    if (out_error) *out_error = GetLastError();
    return FEATHER_SHM_CREATE_FAILED;
  }

  void* view = nullptr;
  const int rc = map_and_validate_shm(section.get(), size, false, &view, out_error);
  if (rc != FEATHER_SHM_OK) {
    return rc;  // RAII closes `section` cleanly.
  }

  out->handle = section.release();
  out->view = view;
  out->size = size;
  out->read_only = 0;
  return FEATHER_SHM_OK;
}

extern "C" int feather_sandbox_shm_open_inherited(void* raw_handle,
                                                  size_t size,
                                                  uint8_t read_only,
                                                  FeatherShmMapping* out,
                                                  uint32_t* out_error) {
  if (out_error) *out_error = 0;
  if (!out) {
    if (out_error) *out_error = ERROR_INVALID_PARAMETER;
    return FEATHER_SHM_INVALID_ARG;
  }
  *out = {};
  if (size == 0 || size > FEATHER_SANDBOX_MAX_SHM_BYTES) {
    if (out_error) *out_error = ERROR_INVALID_PARAMETER;
    return FEATHER_SHM_INVALID_ARG;
  }
  HANDLE h = static_cast<HANDLE>(raw_handle);
  if (!is_valid_handle(h)) {
    if (out_error) *out_error = ERROR_INVALID_HANDLE;
    return FEATHER_SHM_INVALID_HANDLE;
  }

  void* view = nullptr;
  const int rc = map_and_validate_shm(h, size, read_only != 0, &view, out_error);
  if (rc != FEATHER_SHM_OK) {
    return rc;  // Do NOT close `h` on failure.
  }

  // Clear inherit flag now that this process owns the handle.
  SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0);
  out->handle = h;
  out->view = view;
  out->size = size;
  out->read_only = read_only ? 1 : 0;
  return FEATHER_SHM_OK;
}

extern "C" int feather_sandbox_shm_duplicate_raw(void* source_handle,
                                                 uint8_t read_only,
                                                 void** out_handle,
                                                 uint32_t* out_error) {
  if (out_error) *out_error = 0;
  if (!out_handle) {
    if (out_error) *out_error = ERROR_INVALID_PARAMETER;
    return FEATHER_SHM_INVALID_ARG;
  }
  *out_handle = nullptr;
  HANDLE src = static_cast<HANDLE>(source_handle);
  if (!is_valid_handle(src)) {
    if (out_error) *out_error = ERROR_INVALID_HANDLE;
    return FEATHER_SHM_INVALID_HANDLE;
  }

  const DWORD access = read_only ? FILE_MAP_READ : (FILE_MAP_READ | FILE_MAP_WRITE);
  Handle dup;
  SetLastError(0);
  if (!DuplicateHandle(GetCurrentProcess(), src, GetCurrentProcess(), dup.put(), access, FALSE,
                       0)) {
    if (out_error) *out_error = GetLastError();
    return FEATHER_SHM_DUPLICATE_FAILED;
  }
  *out_handle = dup.release();
  return FEATHER_SHM_OK;
}

extern "C" int feather_sandbox_shm_duplicate(void* source_handle,
                                             size_t size,
                                             uint8_t read_only,
                                             FeatherShmMapping* out,
                                             uint32_t* out_error) {
  if (out_error) *out_error = 0;
  if (!out) {
    if (out_error) *out_error = ERROR_INVALID_PARAMETER;
    return FEATHER_SHM_INVALID_ARG;
  }
  *out = {};
  if (size == 0 || size > FEATHER_SANDBOX_MAX_SHM_BYTES) {
    if (out_error) *out_error = ERROR_INVALID_PARAMETER;
    return FEATHER_SHM_INVALID_ARG;
  }

  void* raw_dup = nullptr;
  const int dup_rc =
      feather_sandbox_shm_duplicate_raw(source_handle, read_only, &raw_dup, out_error);
  if (dup_rc != FEATHER_SHM_OK) {
    return dup_rc;
  }
  Handle dup(static_cast<HANDLE>(raw_dup));

  void* view = nullptr;
  const int map_rc = map_and_validate_shm(dup.get(), size, read_only != 0, &view, out_error);
  if (map_rc != FEATHER_SHM_OK) {
    return map_rc;  // RAII closes `dup` cleanly.
  }

  out->handle = dup.release();
  out->view = view;
  out->size = size;
  out->read_only = read_only ? 1 : 0;
  return FEATHER_SHM_OK;
}

extern "C" void feather_sandbox_shm_close(void* view, void* raw_handle) {
  if (view != nullptr) {
    UnmapViewOfFile(view);
  }
  HANDLE h = static_cast<HANDLE>(raw_handle);
  if (is_valid_handle(h)) {
    CloseHandle(h);
  }
}

extern "C" int feather_sandbox_current_handle_count(uint32_t* out_count) {
  if (!out_count) return 0;
  DWORD count = 0;
  if (!GetProcessHandleCount(GetCurrentProcess(), &count)) {
    *out_count = 0;
    return 0;
  }
  *out_count = static_cast<uint32_t>(count);
  return 1;
}
