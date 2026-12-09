// Windows shell helpers for Feather Browser:
// 1. Single-instance IPC (per data-dir key) via message-only HWND + WM_COPYDATA
//    so external link clicks and second launches open cleanly as a new tab in
//    the running window instead of spawning a conflicting browser process.
// 2. Native Win32 Save-As file dialog (`GetSaveFileNameW`) for Feather Lite
//    downloads.

#include "feather_native.h"

#define UNICODE
#define _UNICODE
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <commdlg.h>
#include <shlobj.h>

#include <cstring>
#include <new>
#include <string>

namespace {

constexpr wchar_t kIpcClassName[] = L"FeatherSingleInstanceIpc";
constexpr ULONG_PTR kCopyDataMagic = 0x46544852u;  // "FTHR"

std::wstring utf8_to_wide(const char* data, size_t len) {
    if (!data || len == 0) return {};
    const int needed = MultiByteToWideChar(CP_UTF8, 0, data, static_cast<int>(len), nullptr, 0);
    if (needed <= 0) return {};
    std::wstring out(static_cast<size_t>(needed), L'\0');
    MultiByteToWideChar(CP_UTF8, 0, data, static_cast<int>(len), out.data(), needed);
    return out;
}

std::string wide_to_utf8(const wchar_t* w, size_t len) {
    if (!w || len == 0) return {};
    const int needed = WideCharToMultiByte(CP_UTF8, 0, w, static_cast<int>(len), nullptr, 0, nullptr, nullptr);
    if (needed <= 0) return {};
    std::string out(static_cast<size_t>(needed), '\0');
    WideCharToMultiByte(CP_UTF8, 0, w, static_cast<int>(len), out.data(), needed, nullptr, nullptr);
    return out;
}

struct FeatherSingleInstanceImpl {
    HWND ipc_hwnd = nullptr;
    HWND main_hwnd = nullptr;
    FeatherSingleInstanceCallback callback = nullptr;
    void* user_data = nullptr;
};

LRESULT CALLBACK ipc_wnd_proc(HWND hwnd, UINT msg, WPARAM wparam, LPARAM lparam) {
    if (msg == WM_NCCREATE) {
        auto* cs = reinterpret_cast<CREATESTRUCTW*>(lparam);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(cs->lpCreateParams));
        return TRUE;
    }
    auto* self = reinterpret_cast<FeatherSingleInstanceImpl*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    if (!self) return DefWindowProcW(hwnd, msg, wparam, lparam);

    if (msg == WM_COPYDATA) {
        auto* cds = reinterpret_cast<const COPYDATASTRUCT*>(lparam);
        if (cds && cds->dwData == kCopyDataMagic) {
            if (self->main_hwnd) {
                if (IsIconic(self->main_hwnd)) {
                    ShowWindow(self->main_hwnd, SW_RESTORE);
                }
                SetForegroundWindow(self->main_hwnd);
            }
            if (self->callback) {
                const auto* bytes = reinterpret_cast<const uint8_t*>(cds->lpData);
                self->callback(self->user_data, bytes, static_cast<size_t>(cds->cbData));
            }
            return TRUE;
        }
    }
    return DefWindowProcW(hwnd, msg, wparam, lparam);
}

void ensure_ipc_class_registered() {
    static bool registered = false;
    if (registered) return;
    WNDCLASSEXW wc{};
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = ipc_wnd_proc;
    wc.hInstance = GetModuleHandleW(nullptr);
    wc.lpszClassName = kIpcClassName;
    if (RegisterClassExW(&wc) != 0 || GetLastError() == ERROR_CLASS_ALREADY_EXISTS) {
        registered = true;
    }
}

}  // namespace

extern "C" int feather_single_instance_try_forward(
    const char* key_utf8,
    const char* payload_utf8,
    size_t payload_len) {
    if (!key_utf8 || !*key_utf8) return 0;
    const std::wstring title = utf8_to_wide(key_utf8, std::strlen(key_utf8));
    if (title.empty()) return 0;

    HWND target = FindWindowExW(HWND_MESSAGE, nullptr, kIpcClassName, title.c_str());
    if (!target) return 0;

    DWORD target_pid = 0;
    GetWindowThreadProcessId(target, &target_pid);
    if (target_pid != 0) {
        AllowSetForegroundWindow(target_pid);
    }

    COPYDATASTRUCT cds{};
    cds.dwData = kCopyDataMagic;
    cds.cbData = static_cast<DWORD>(payload_len);
    cds.lpData = const_cast<char*>(payload_utf8);
    DWORD_PTR result = 0;
    const LRESULT ok = SendMessageTimeoutW(
        target, WM_COPYDATA, 0, reinterpret_cast<LPARAM>(&cds),
        SMTO_ABORTIFHUNG | SMTO_NORMAL, 2500, &result);
    return (ok != 0 && result != 0) ? 1 : 0;
}

extern "C" FeatherSingleInstance* feather_single_instance_create(
    const char* key_utf8,
    void* main_hwnd,
    FeatherSingleInstanceCallback callback,
    void* user_data) {
    if (!key_utf8 || !*key_utf8) return nullptr;
    ensure_ipc_class_registered();

    const std::wstring title = utf8_to_wide(key_utf8, std::strlen(key_utf8));
    if (title.empty()) return nullptr;

    auto* impl = new (std::nothrow) FeatherSingleInstanceImpl();
    if (!impl) return nullptr;
    impl->main_hwnd = reinterpret_cast<HWND>(main_hwnd);
    impl->callback = callback;
    impl->user_data = user_data;

    impl->ipc_hwnd = CreateWindowExW(
        0, kIpcClassName, title.c_str(), 0,
        0, 0, 0, 0, HWND_MESSAGE, nullptr, GetModuleHandleW(nullptr), impl);
    if (!impl->ipc_hwnd) {
        delete impl;
        return nullptr;
    }
    return reinterpret_cast<FeatherSingleInstance*>(impl);
}

extern "C" void feather_single_instance_destroy(FeatherSingleInstance* handle) {
    if (!handle) return;
    auto* impl = reinterpret_cast<FeatherSingleInstanceImpl*>(handle);
    if (impl->ipc_hwnd) {
        SetWindowLongPtrW(impl->ipc_hwnd, GWLP_USERDATA, 0);
        DestroyWindow(impl->ipc_hwnd);
        impl->ipc_hwnd = nullptr;
    }
    delete impl;
}

extern "C" int feather_save_file_dialog(
    void* owner_hwnd,
    const uint8_t* default_name_utf8,
    size_t name_len,
    uint8_t* out_path_utf8,
    size_t out_cap,
    size_t* out_len) {
    if (!out_path_utf8 || out_cap == 0 || !out_len) return 0;
    *out_len = 0;

    wchar_t file_buf[MAX_PATH * 4]{};
    if (default_name_utf8 && name_len > 0) {
        std::wstring def = utf8_to_wide(reinterpret_cast<const char*>(default_name_utf8), name_len);
        if (!def.empty()) {
            wcsncpy_s(file_buf, _countof(file_buf), def.c_str(), _TRUNCATE);
        }
    }

    std::wstring init_dir;
    PWSTR downloads_dir = nullptr;
    if (SUCCEEDED(SHGetKnownFolderPath(FOLDERID_Downloads, 0, nullptr, &downloads_dir)) && downloads_dir) {
        init_dir.assign(downloads_dir);
        CoTaskMemFree(downloads_dir);
    }

    OPENFILENAMEW ofn{};
    ofn.lStructSize = sizeof(ofn);
    ofn.hwndOwner = reinterpret_cast<HWND>(owner_hwnd);
    ofn.lpstrFilter = L"All Files (*.*)\0*.*\0";
    ofn.nFilterIndex = 1;
    ofn.lpstrFile = file_buf;
    ofn.nMaxFile = static_cast<DWORD>(_countof(file_buf));
    ofn.lpstrInitialDir = init_dir.empty() ? nullptr : init_dir.c_str();
    ofn.lpstrTitle = L"Save File \u2014 Feather Browser";
    ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_EXPLORER;

    if (!GetSaveFileNameW(&ofn)) {
        return 0;
    }

    const std::string utf8 = wide_to_utf8(file_buf, std::wcslen(file_buf));
    if (utf8.empty() || utf8.size() >= out_cap) {
        return 0;
    }
    std::memcpy(out_path_utf8, utf8.data(), utf8.size());
    out_path_utf8[utf8.size()] = 0;
    *out_len = utf8.size();
    return 1;
}
