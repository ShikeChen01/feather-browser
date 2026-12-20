// Cross-platform dynamic loader for OS-provided ICU libraries.
//
// - Windows: `System32\icu.dll` via `LoadLibraryExW(..., LOAD_LIBRARY_SEARCH_SYSTEM32)`.
// - macOS:   `/usr/lib/libicucore.A.dylib` (unversioned symbols) via `dlopen`.
// - Linux & other Unix: `libicuuc.so*` + matching `libicui18n.so*` via `dlopen`,
//   auto-detecting the symbol version suffix (`""` or `"_NN"`).
#pragma once

#include <cstring>

#ifdef _WIN32

#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>

namespace feather_icu_dl {

struct IcuLibrary {
  HMODULE mod = nullptr;

  bool open() {
    // LOAD_LIBRARY_SEARCH_SYSTEM32 ensures we only ever load the OS icu.dll.
    mod = LoadLibraryExW(L"icu.dll", nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32);
    return mod != nullptr;
  }

  bool is_open() const { return mod != nullptr; }

  void close() {
    if (mod) {
      FreeLibrary(mod);
      mod = nullptr;
    }
  }

  template <typename Fn>
  bool load_sym(const char* name, Fn& out) const {
    if (!mod || !name) return false;
    FARPROC proc = GetProcAddress(mod, name);
    if (!proc) return false;
    static_assert(sizeof(out) == sizeof(proc), "function pointer size mismatch");
    std::memcpy(&out, &proc, sizeof(out));
    return true;
  }
};

}  // namespace feather_icu_dl

#else  // !_WIN32

#include <dlfcn.h>

#include <cstdio>
#include <string>

namespace feather_icu_dl {

struct IcuLibrary {
  void* uc_handle = nullptr;
  void* i18n_handle = nullptr;
  std::string suffix;

  bool is_open() const { return uc_handle != nullptr && i18n_handle != nullptr; }

  void close() {
    if (i18n_handle && i18n_handle != uc_handle) {
      dlclose(i18n_handle);
    }
    if (uc_handle) {
      dlclose(uc_handle);
    }
    uc_handle = nullptr;
    i18n_handle = nullptr;
    suffix.clear();
  }

  template <typename Fn>
  bool load_sym(const char* name, Fn& out) const {
    if (!uc_handle || !i18n_handle || !name) return false;
    void* sym = nullptr;
    if (suffix.empty()) {
      sym = dlsym(i18n_handle, name);
      if (!sym && uc_handle != i18n_handle) {
        sym = dlsym(uc_handle, name);
      }
    } else {
      std::string full(name);
      full += suffix;
      sym = dlsym(i18n_handle, full.c_str());
      if (!sym && uc_handle != i18n_handle) {
        sym = dlsym(uc_handle, full.c_str());
      }
    }
    if (!sym) return false;
    static_assert(sizeof(out) == sizeof(sym), "function pointer size mismatch");
    std::memcpy(&out, &sym, sizeof(out));
    return true;
  }

#ifdef __APPLE__
  bool open() {
    void* h = dlopen("/usr/lib/libicucore.A.dylib", RTLD_LAZY | RTLD_LOCAL);
    if (!h) return false;
    if (!dlsym(h, "u_getVersion")) {
      dlclose(h);
      return false;
    }
    uc_handle = h;
    i18n_handle = h;
    suffix.clear();
    return true;
  }
#else
  static bool detect_suffix(void* uc, int hint_ver, std::string& out_suffix) {
    if (dlsym(uc, "u_getVersion") != nullptr) {
      out_suffix.clear();
      return true;
    }
    char probe[32];
    if (hint_ver > 0) {
      std::snprintf(probe, sizeof(probe), "u_getVersion_%d", hint_ver);
      if (dlsym(uc, probe) != nullptr) {
        out_suffix = "_" + std::to_string(hint_ver);
        return true;
      }
    }
    for (int ver = 80; ver >= 60; --ver) {
      if (ver == hint_ver) continue;
      std::snprintf(probe, sizeof(probe), "u_getVersion_%d", ver);
      if (dlsym(uc, probe) != nullptr) {
        out_suffix = "_" + std::to_string(ver);
        return true;
      }
    }
    return false;
  }

  bool try_open_pair(const char* uc_name, const char* i18n_name, int hint_ver) {
    void* uc = dlopen(uc_name, RTLD_LAZY | RTLD_LOCAL);
    if (!uc) return false;
    void* i18n = dlopen(i18n_name, RTLD_LAZY | RTLD_LOCAL);
    if (!i18n) {
      dlclose(uc);
      return false;
    }
    std::string detected;
    if (!detect_suffix(uc, hint_ver, detected)) {
      dlclose(i18n);
      dlclose(uc);
      return false;
    }
    uc_handle = uc;
    i18n_handle = i18n;
    suffix = std::move(detected);
    return true;
  }

  bool open() {
    if (try_open_pair("libicuuc.so", "libicui18n.so", 0)) {
      return true;
    }
    for (int ver = 78; ver >= 66; --ver) {
      char uc_name[32];
      char i18n_name[32];
      std::snprintf(uc_name, sizeof(uc_name), "libicuuc.so.%d", ver);
      std::snprintf(i18n_name, sizeof(i18n_name), "libicui18n.so.%d", ver);
      if (try_open_pair(uc_name, i18n_name, ver)) {
        return true;
      }
    }
    return false;
  }
#endif
};

}  // namespace feather_icu_dl

#endif  // _WIN32
