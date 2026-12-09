// Native Win32 UI, LZMS decompression, Shell shortcuts, and Add/Remove Programs
// registration for Feather Browser Setup.

#include "installer.h"

#define UNICODE
#define _UNICODE
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <commctrl.h>
#include <compressapi.h>
#include <objbase.h>
#include <shlobj.h>
#include <shobjidl.h>
#include <tlhelp32.h>

#include <cstring>
#include <string>
#include <vector>

namespace {

constexpr WORD kFeatherIconId = 1;

constexpr int kBtnInstallPrimary = 1001;
constexpr int kBtnInstallSecondary = 1002;
constexpr int kBtnLaunchBrowser = 2001;
constexpr int kBtnConfirmUninstall = 3001;

const wchar_t* as_wide(const uint16_t* s) {
    return reinterpret_cast<const wchar_t*>(s);
}

void ensure_common_controls() {
    static bool initialized = false;
    if (!initialized) {
        INITCOMMONCONTROLSEX icc{};
        icc.dwSize = sizeof(icc);
        icc.dwICC = ICC_STANDARD_CLASSES | ICC_LINK_CLASS;
        InitCommonControlsEx(&icc);
        initialized = true;
    }
}

struct ComScope {
    HRESULT hr = E_FAIL;
    bool should_uninit = false;

    ComScope() {
        hr = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        if (hr == S_OK || hr == S_FALSE) {
            should_uninit = true;
        }
    }

    ~ComScope() {
        if (should_uninit) {
            CoUninitialize();
        }
    }

    bool ok() const {
        return SUCCEEDED(hr) || hr == RPC_E_CHANGED_MODE;
    }
};

LONG reg_set_string(HKEY key, const wchar_t* name, const std::wstring& value) {
    const DWORD byte_len = static_cast<DWORD>((value.size() + 1) * sizeof(wchar_t));
    return RegSetValueExW(
        key,
        name,
        0,
        REG_SZ,
        reinterpret_cast<const BYTE*>(value.c_str()),
        byte_len);
}

LONG reg_set_dword(HKEY key, const wchar_t* name, DWORD value) {
    return RegSetValueExW(
        key,
        name,
        0,
        REG_DWORD,
        reinterpret_cast<const BYTE*>(&value),
        sizeof(DWORD));
}

bool has_unsafe_cmd_chars(const wchar_t* s) {
    if (!s || *s == L'\0') {
        return true;
    }
    for (const wchar_t* p = s; *p != L'\0'; ++p) {
        switch (*p) {
            case L'"':
            case L'&':
            case L'|':
            case L'<':
            case L'>':
            case L'^':
            case L'%':
            case L'!':
            case L'\r':
            case L'\n':
                return true;
            default:
                if (*p < 0x20) {
                    return true;
                }
                break;
        }
    }
    return false;
}

bool is_valid_std_handle(DWORD id) {
    HANDLE h = GetStdHandle(id);
    return h != nullptr && h != INVALID_HANDLE_VALUE;
}

LONG reg_read_string_optional(
    HKEY key,
    const wchar_t* name,
    uint16_t* out_buf,
    size_t out_cap,
    size_t* out_len) {
    if (!out_buf || out_cap == 0 || !out_len) {
        return ERROR_INVALID_PARAMETER;
    }
    out_buf[0] = 0;
    *out_len = 0;

    DWORD byte_len = static_cast<DWORD>(out_cap * sizeof(uint16_t));
    const LONG rc = RegGetValueW(
        key,
        nullptr,
        name,
        RRF_RT_REG_SZ,
        nullptr,
        out_buf,
        &byte_len);
    if (rc == ERROR_FILE_NOT_FOUND || rc == ERROR_PATH_NOT_FOUND) {
        out_buf[0] = 0;
        *out_len = 0;
        return ERROR_SUCCESS;
    }
    if (rc != ERROR_SUCCESS) {
        out_buf[0] = 0;
        *out_len = 0;
        return rc;
    }
    // `RegGetValueW` guarantees NUL termination for `RRF_RT_REG_SZ`.
    *out_len = std::wcslen(as_wide(out_buf));
    return ERROR_SUCCESS;
}

std::wstring normalize_win_path(const wchar_t* raw) {
    if (!raw) {
        return {};
    }
    std::wstring path(raw);
    for (wchar_t& ch : path) {
        if (ch == L'/') {
            ch = L'\\';
        }
    }
    if (path.size() >= 4 && path.compare(0, 4, L"\\\\?\\") == 0) {
        path.erase(0, 4);
    }
    while (path.size() > 3 && path.back() == L'\\') {
        path.pop_back();
    }
    if (path.size() > 1 && path.back() == L'\\' && !(path.size() == 3 && path[1] == L':')) {
        path.pop_back();
    }
    return path;
}

bool is_inside_directory(const std::wstring& exe_path, const std::wstring& norm_dir) {
    if (norm_dir.empty()) {
        return false;
    }
    const std::wstring norm_exe = normalize_win_path(exe_path.c_str());
    if (norm_exe.size() <= norm_dir.size()) {
        return false;
    }
    if (_wcsnicmp(norm_exe.c_str(), norm_dir.c_str(), norm_dir.size()) != 0) {
        return false;
    }
    if (norm_dir.back() == L'\\') {
        return true;
    }
    return norm_exe[norm_dir.size()] == L'\\';
}

bool is_feather_process_name(const wchar_t* exe_name) {
    return _wcsicmp(exe_name, L"feather.exe") == 0 ||
           _wcsicmp(exe_name, L"feather-viewer.exe") == 0;
}

struct CloseWindowContext {
    const std::vector<DWORD>* pids;
};

BOOL CALLBACK close_matching_windows_proc(HWND hwnd, LPARAM lparam) {
    const auto* ctx = reinterpret_cast<const CloseWindowContext*>(lparam);
    if (!ctx || !ctx->pids) {
        return FALSE;
    }
    DWORD pid = 0;
    GetWindowThreadProcessId(hwnd, &pid);
    for (DWORD target_pid : *ctx->pids) {
        if (pid == target_pid) {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
            break;
        }
    }
    return TRUE;
}

}  // namespace

extern "C" void feather_attach_parent_console_if_needed(void) {
    if (!is_valid_std_handle(STD_OUTPUT_HANDLE) && !is_valid_std_handle(STD_ERROR_HANDLE)) {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

extern "C" uint32_t feather_decompress_lzms(
    const uint8_t* src,
    size_t src_len,
    uint8_t* dst,
    size_t dst_len,
    size_t* out_len) {
    if (!src || src_len == 0 || !dst || dst_len == 0 || !out_len) {
        return ERROR_INVALID_PARAMETER;
    }
    *out_len = 0;

    DECOMPRESSOR_HANDLE decompressor = nullptr;
    if (!CreateDecompressor(COMPRESS_ALGORITHM_LZMS, nullptr, &decompressor)) {
        return GetLastError();
    }

    SIZE_T actual_len = 0;
    const BOOL ok = Decompress(
        decompressor,
        src,
        src_len,
        dst,
        dst_len,
        &actual_len);
    const DWORD err = ok ? ERROR_SUCCESS : GetLastError();
    CloseDecompressor(decompressor);

    if (err == ERROR_SUCCESS) {
        *out_len = static_cast<size_t>(actual_len);
    }
    return static_cast<uint32_t>(err);
}

extern "C" uint32_t feather_get_known_folder(
    int32_t folder_id,
    uint16_t* out_buf,
    size_t out_cap,
    size_t* out_len) {
    if (!out_buf || out_cap == 0 || !out_len) {
        return ERROR_INVALID_PARAMETER;
    }
    *out_len = 0;

    KNOWNFOLDERID rfid{};
    switch (folder_id) {
        case FEATHER_FOLDER_LOCAL_APPDATA:
            rfid = FOLDERID_LocalAppData;
            break;
        case FEATHER_FOLDER_START_MENU_PROGRAMS:
            rfid = FOLDERID_Programs;
            break;
        case FEATHER_FOLDER_DESKTOP:
            rfid = FOLDERID_Desktop;
            break;
        default:
            return ERROR_INVALID_PARAMETER;
    }

    PWSTR raw_path = nullptr;
    const HRESULT hr = SHGetKnownFolderPath(rfid, KF_FLAG_CREATE, nullptr, &raw_path);
    if (FAILED(hr) || !raw_path) {
        if (raw_path) {
            CoTaskMemFree(raw_path);
        }
        return static_cast<uint32_t>(hr);
    }

    const size_t len = std::wcslen(raw_path);
    if (len + 1 > out_cap) {
        CoTaskMemFree(raw_path);
        return ERROR_INSUFFICIENT_BUFFER;
    }

    std::memcpy(out_buf, raw_path, (len + 1) * sizeof(uint16_t));
    *out_len = len;
    CoTaskMemFree(raw_path);
    return ERROR_SUCCESS;
}

extern "C" uint32_t feather_create_shortcut(
    const uint16_t* lnk_path,
    const uint16_t* target_path,
    const uint16_t* arguments,
    const uint16_t* working_dir,
    const uint16_t* icon_path,
    int32_t icon_index,
    const uint16_t* description) {
    if (!lnk_path || !target_path || !working_dir || !icon_path || !description) {
        return ERROR_INVALID_PARAMETER;
    }

    ComScope com;
    if (!com.ok()) {
        return static_cast<uint32_t>(com.hr);
    }

    IShellLinkW* shell_link = nullptr;
    HRESULT hr = CoCreateInstance(
        CLSID_ShellLink,
        nullptr,
        CLSCTX_INPROC_SERVER,
        IID_IShellLinkW,
        reinterpret_cast<void**>(&shell_link));
    if (FAILED(hr) || !shell_link) {
        return static_cast<uint32_t>(hr);
    }

    hr = shell_link->SetPath(as_wide(target_path));
    if (SUCCEEDED(hr) && arguments) {
        hr = shell_link->SetArguments(as_wide(arguments));
    }
    if (SUCCEEDED(hr)) {
        hr = shell_link->SetWorkingDirectory(as_wide(working_dir));
    }
    if (SUCCEEDED(hr)) {
        hr = shell_link->SetIconLocation(as_wide(icon_path), icon_index);
    }
    if (SUCCEEDED(hr)) {
        hr = shell_link->SetDescription(as_wide(description));
    }

    IPersistFile* persist = nullptr;
    if (SUCCEEDED(hr)) {
        hr = shell_link->QueryInterface(IID_IPersistFile, reinterpret_cast<void**>(&persist));
    }
    if (SUCCEEDED(hr) && persist) {
        hr = persist->Save(as_wide(lnk_path), TRUE);
    }

    if (persist) {
        persist->Release();
    }
    shell_link->Release();
    return SUCCEEDED(hr) ? ERROR_SUCCESS : static_cast<uint32_t>(hr);
}

extern "C" uint32_t feather_register_uninstall(
    const uint16_t* reg_subkey,
    const uint16_t* app_name,
    const uint16_t* install_dir,
    const uint16_t* display_version,
    const uint16_t* payload_sha256,
    uint32_t estimated_size_kb) {
    if (!reg_subkey || as_wide(reg_subkey)[0] == L'\0' ||
        !app_name || as_wide(app_name)[0] == L'\0' ||
        !install_dir || !display_version) {
        return ERROR_INVALID_PARAMETER;
    }

    HKEY key = nullptr;
    LONG rc = RegCreateKeyExW(
        HKEY_CURRENT_USER,
        as_wide(reg_subkey),
        0,
        nullptr,
        REG_OPTION_NON_VOLATILE,
        KEY_WRITE,
        nullptr,
        &key,
        nullptr);
    if (rc != ERROR_SUCCESS) {
        return static_cast<uint32_t>(rc);
    }

    const std::wstring name(as_wide(app_name));
    const std::wstring dir(as_wide(install_dir));
    const std::wstring version(as_wide(display_version));
    const std::wstring display_icon = dir + L"\\feather.exe,0";
    const std::wstring uninstall_cmd = L"\"" + dir + L"\\uninstall.exe\" --uninstall";
    const std::wstring quiet_uninstall_cmd = L"\"" + dir + L"\\uninstall.exe\" --uninstall --silent";

    if (rc == ERROR_SUCCESS) rc = reg_set_string(key, L"DisplayName", name);
    if (rc == ERROR_SUCCESS) rc = reg_set_string(key, L"DisplayVersion", version);
    if (rc == ERROR_SUCCESS) rc = reg_set_string(key, L"Publisher", L"Feather Browser");
    if (rc == ERROR_SUCCESS) rc = reg_set_string(key, L"InstallLocation", dir);
    if (rc == ERROR_SUCCESS) rc = reg_set_string(key, L"DisplayIcon", display_icon);
    if (rc == ERROR_SUCCESS) rc = reg_set_string(key, L"UninstallString", uninstall_cmd);
    if (rc == ERROR_SUCCESS) rc = reg_set_string(key, L"QuietUninstallString", quiet_uninstall_cmd);
    if (rc == ERROR_SUCCESS && payload_sha256 && as_wide(payload_sha256)[0] != L'\0') {
        rc = reg_set_string(key, L"PayloadSha256", std::wstring(as_wide(payload_sha256)));
    }
    if (rc == ERROR_SUCCESS) rc = reg_set_dword(key, L"EstimatedSize", estimated_size_kb);
    if (rc == ERROR_SUCCESS) rc = reg_set_dword(key, L"NoModify", 1);
    if (rc == ERROR_SUCCESS) rc = reg_set_dword(key, L"NoRepair", 1);

    RegCloseKey(key);
    return static_cast<uint32_t>(rc);
}

extern "C" uint32_t feather_query_installed_app(
    const uint16_t* reg_subkey,
    uint16_t* out_version_buf,
    size_t out_version_cap,
    size_t* out_version_len,
    uint16_t* out_install_dir_buf,
    size_t out_install_dir_cap,
    size_t* out_install_dir_len,
    uint16_t* out_payload_sha256_buf,
    size_t out_payload_sha256_cap,
    size_t* out_payload_sha256_len) {
    if (!reg_subkey || as_wide(reg_subkey)[0] == L'\0' ||
        !out_version_buf || out_version_cap == 0 || !out_version_len ||
        !out_install_dir_buf || out_install_dir_cap == 0 || !out_install_dir_len ||
        !out_payload_sha256_buf || out_payload_sha256_cap == 0 || !out_payload_sha256_len) {
        return ERROR_INVALID_PARAMETER;
    }

    out_version_buf[0] = 0;
    *out_version_len = 0;
    out_install_dir_buf[0] = 0;
    *out_install_dir_len = 0;
    out_payload_sha256_buf[0] = 0;
    *out_payload_sha256_len = 0;

    HKEY key = nullptr;
    LONG rc = RegOpenKeyExW(HKEY_CURRENT_USER, as_wide(reg_subkey), 0, KEY_READ, &key);
    if (rc != ERROR_SUCCESS) {
        return static_cast<uint32_t>(rc);
    }

    rc = reg_read_string_optional(key, L"DisplayVersion", out_version_buf, out_version_cap, out_version_len);
    if (rc == ERROR_SUCCESS) {
        rc = reg_read_string_optional(
            key,
            L"InstallLocation",
            out_install_dir_buf,
            out_install_dir_cap,
            out_install_dir_len);
    }
    if (rc == ERROR_SUCCESS) {
        rc = reg_read_string_optional(
            key,
            L"PayloadSha256",
            out_payload_sha256_buf,
            out_payload_sha256_cap,
            out_payload_sha256_len);
    }

    RegCloseKey(key);
    return static_cast<uint32_t>(rc);
}

extern "C" uint32_t feather_detect_webview2_runtime(
    uint16_t* out_ver_buf,
    size_t out_ver_cap,
    size_t* out_ver_len) {
    if (!out_ver_buf || out_ver_cap == 0 || !out_ver_len) {
        return ERROR_INVALID_PARAMETER;
    }
    out_ver_buf[0] = 0;
    *out_ver_len = 0;

    struct Probe {
        HKEY root;
        const wchar_t* subkey;
    };
    const Probe kProbes[] = {
        {HKEY_LOCAL_MACHINE, L"SOFTWARE\\WOW6432Node\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"},
        {HKEY_LOCAL_MACHINE, L"SOFTWARE\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"},
        {HKEY_CURRENT_USER,  L"Software\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"},
    };
    for (const auto& p : kProbes) {
        HKEY key = nullptr;
        if (RegOpenKeyExW(p.root, p.subkey, 0, KEY_READ, &key) == ERROR_SUCCESS) {
            size_t len = 0;
            const LONG rc = reg_read_string_optional(key, L"pv", out_ver_buf, out_ver_cap, &len);
            RegCloseKey(key);
            if (rc == ERROR_SUCCESS && len > 0) {
                const std::wstring v(as_wide(out_ver_buf), len);
                if (v != L"0.0.0.0") {
                    *out_ver_len = len;
                    return ERROR_SUCCESS;
                }
            }
            out_ver_buf[0] = 0;
        }
    }
    return ERROR_FILE_NOT_FOUND;
}

extern "C" uint32_t feather_unregister_uninstall(const uint16_t* reg_subkey) {
    if (!reg_subkey || as_wide(reg_subkey)[0] == L'\0') {
        return ERROR_INVALID_PARAMETER;
    }
    const LONG rc = RegDeleteTreeW(HKEY_CURRENT_USER, as_wide(reg_subkey));
    if (rc == ERROR_SUCCESS || rc == ERROR_FILE_NOT_FOUND || rc == ERROR_PATH_NOT_FOUND) {
        return ERROR_SUCCESS;
    }
    return static_cast<uint32_t>(rc);
}

extern "C" uint32_t feather_stop_running_processes(
    const uint16_t* dir_path,
    uint32_t timeout_ms,
    uint32_t* out_stopped_count) {
    if (out_stopped_count) {
        *out_stopped_count = 0;
    }
    if (!dir_path) {
        return ERROR_INVALID_PARAMETER;
    }

    const std::wstring norm_dir = normalize_win_path(as_wide(dir_path));
    if (norm_dir.empty()) {
        return ERROR_INVALID_PARAMETER;
    }

    HANDLE snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if (snap == INVALID_HANDLE_VALUE) {
        return static_cast<uint32_t>(GetLastError());
    }

    const DWORD self_pid = GetCurrentProcessId();
    std::vector<DWORD> matched_pids;
    std::vector<HANDLE> matched_handles;

    PROCESSENTRY32W pe{};
    pe.dwSize = sizeof(pe);
    if (Process32FirstW(snap, &pe)) {
        do {
            if (pe.th32ProcessID == 0 || pe.th32ProcessID == self_pid) {
                continue;
            }
            if (!is_feather_process_name(pe.szExeFile)) {
                continue;
            }

            HANDLE hproc = OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | SYNCHRONIZE,
                FALSE,
                pe.th32ProcessID);
            if (!hproc) {
                continue;
            }

            std::wstring image_path(1024, L'\0');
            DWORD len = static_cast<DWORD>(image_path.size());
            if (QueryFullProcessImageNameW(hproc, 0, image_path.data(), &len)) {
                image_path.resize(len);
                if (is_inside_directory(image_path, norm_dir)) {
                    matched_pids.push_back(pe.th32ProcessID);
                    matched_handles.push_back(hproc);
                    continue;
                }
            }
            CloseHandle(hproc);
        } while (Process32NextW(snap, &pe));
    }
    CloseHandle(snap);

    if (matched_handles.empty()) {
        return ERROR_SUCCESS;
    }

    // Phase 1: ask top-level Feather windows to close gracefully so session/config flushes.
    CloseWindowContext ctx{&matched_pids};
    EnumWindows(close_matching_windows_proc, reinterpret_cast<LPARAM>(&ctx));

    const ULONGLONG deadline = GetTickCount64() + static_cast<ULONGLONG>(timeout_ms);
    for (HANDLE h : matched_handles) {
        const ULONGLONG now = GetTickCount64();
        const DWORD remaining = (now < deadline) ? static_cast<DWORD>(deadline - now) : 0;
        WaitForSingleObject(h, remaining);
    }

    // Phase 2: terminate any remaining locked processes from this install folder and wait.
    uint32_t stopped = 0;
    for (HANDLE h : matched_handles) {
        if (WaitForSingleObject(h, 0) == WAIT_TIMEOUT) {
            TerminateProcess(h, 1);
            WaitForSingleObject(h, 2000);
        }
        ++stopped;
        CloseHandle(h);
    }

    if (out_stopped_count) {
        *out_stopped_count = stopped;
    }
    return ERROR_SUCCESS;
}

extern "C" uint32_t feather_ui_show_install_dialog(
    const uint16_t* app_name,
    int32_t edition,
    const uint16_t* install_dir,
    const uint16_t* app_version,
    int32_t install_status,
    const uint16_t* status_summary,
    int32_t* out_choice) {
    if (!app_name || as_wide(app_name)[0] == L'\0' ||
        (edition != FEATHER_EDITION_LITE && edition != FEATHER_EDITION_FULL) ||
        !install_dir || !app_version || !status_summary || !out_choice) {
        return ERROR_INVALID_PARAMETER;
    }
    *out_choice = FEATHER_CHOICE_CANCEL;
    ensure_common_controls();

    const std::wstring name(as_wide(app_name));
    const std::wstring window_title = name + L" Setup";
    const std::wstring ver(as_wide(app_version));
    const std::wstring content =
        std::wstring(as_wide(status_summary)) +
        L"\n\nInstall location:\n" +
        as_wide(install_dir);

    std::wstring instruction;
    std::wstring primary_btn_text;
    std::wstring secondary_btn_text;
    int default_button = kBtnInstallPrimary;

    if (edition == FEATHER_EDITION_FULL) {
        switch (install_status) {
            case FEATHER_STATUS_OLDER:
                instruction = L"Older version detected \u2014 update & reinstall " + name + L" v" + ver;
                primary_btn_text =
                    L"Update & Reinstall Feather Full (Tuned WebView2 + Native Win32 UI)\n"
                    L"Recommended \u2014 closes Feather, removes older files, and installs v" + ver +
                    L" (100% Web Compat + 4,800-Host Blocker + Hibernate)";
                secondary_btn_text =
                    L"Update & Reinstall Feather Full (WebView2 + HTML Toolbar)\n"
                    L"Closes Feather, removes older files, and installs v" + ver + L" with the classic HTML toolbar";
                break;
            case FEATHER_STATUS_WRONG:
                instruction = L"Wrong or incomplete installation detected \u2014 reinstall " + name + L" v" + ver;
                primary_btn_text =
                    L"Clean Reinstall Feather Full (Tuned WebView2 + Native Win32 UI)\n"
                    L"Recommended \u2014 closes Feather, replaces mismatched files, and installs v" + ver +
                    L" (100% Web Compat + 4,800-Host Blocker + Hibernate)";
                secondary_btn_text =
                    L"Clean Reinstall Feather Full (WebView2 + HTML Toolbar)\n"
                    L"Closes Feather, replaces mismatched files, and installs v" + ver + L" with the classic HTML toolbar";
                break;
            case FEATHER_STATUS_UP_TO_DATE:
                instruction = name + L" v" + ver + L" is already up to date";
                primary_btn_text =
                    L"Reinstall Feather Full (Tuned WebView2 + Native Win32 UI)\n"
                    L"Cleanly reinstalls v" + ver + L" with native Win32 toolbar & tuned WebView2 engine";
                secondary_btn_text =
                    L"Reinstall Feather Full (WebView2 + HTML Toolbar)\n"
                    L"Cleanly reinstalls v" + ver + L" with the classic HTML toolbar";
                default_button = IDCANCEL;
                break;
            case FEATHER_STATUS_FRESH:
            default:
                instruction = L"Install " + name + L" v" + ver;
                primary_btn_text =
                    L"Install Feather Full (100% Web Compat \u2014 Tuned WebView2 + Native UI)\n"
                    L"Recommended \u2014 full Chromium compatibility with native Win32 toolbar, 4,800-host blocker & hibernation";
                secondary_btn_text =
                    L"Install Feather Full (WebView2 + Classic HTML Toolbar)\n"
                    L"Uses the embedded HTML toolbar instead of the native Win32 toolbar";
                break;
        }
    } else {
        switch (install_status) {
            case FEATHER_STATUS_OLDER:
                instruction = L"Older version detected \u2014 update & reinstall " + name + L" v" + ver;
                primary_btn_text =
                    L"Update & Reinstall Feather Lite (Pure Rust, Zero WebView2 \u2014 ~25 MiB/tab)\n"
                    L"Recommended \u2014 closes Feather, removes older files, and cleanly installs v" + ver +
                    L" with native Win32 UI";
                secondary_btn_text =
                    L"Update & Reinstall with Feather Rust + HTML Toolbar\n"
                    L"Closes Feather, removes older files, and cleanly installs v" + ver +
                    L" with HTML toolbar";
                break;
            case FEATHER_STATUS_WRONG:
                instruction = L"Wrong or incomplete installation detected \u2014 reinstall " + name + L" v" + ver;
                primary_btn_text =
                    L"Clean Reinstall Feather Lite (Pure Rust, Zero WebView2 \u2014 ~25 MiB/tab)\n"
                    L"Recommended \u2014 closes Feather, replaces mismatched files, and installs v" + ver +
                    L" with native Win32 UI";
                secondary_btn_text =
                    L"Clean Reinstall with Feather Rust + HTML Toolbar\n"
                    L"Closes Feather, replaces mismatched files, and installs v" + ver +
                    L" with HTML toolbar";
                break;
            case FEATHER_STATUS_UP_TO_DATE:
                instruction = name + L" v" + ver + L" is already up to date";
                primary_btn_text =
                    L"Reinstall / Use Feather Lite (Pure Rust, Zero WebView2 \u2014 ~25 MiB/tab)\n"
                    L"Cleanly reinstalls v" + ver + L" with native Win32 toolbar";
                secondary_btn_text =
                    L"Reinstall / Switch to Feather Rust + HTML Toolbar\n"
                    L"Cleanly reinstalls v" + ver + L" with sandboxed Rust engine + HTML toolbar";
                default_button = IDCANCEL;
                break;
            case FEATHER_STATUS_FRESH:
            default:
                instruction = L"Install " + name + L" v" + ver;
                primary_btn_text =
                    L"Install Feather Lite (Pure Rust, Zero WebView2 \u2014 ~25 MiB/tab)\n"
                    L"Recommended \u2014 pure-Rust engine + native Win32 toolbar with Start Menu & Desktop shortcuts";
                secondary_btn_text =
                    L"Install with Feather Rust + HTML Toolbar\n"
                    L"Sandboxed pure-Rust engine with HTML toolbar and Start Menu & Desktop shortcuts";
                break;
        }
    }

    const TASKDIALOG_BUTTON buttons[] = {
        {kBtnInstallPrimary, primary_btn_text.c_str()},
        {kBtnInstallSecondary, secondary_btn_text.c_str()},
    };

    TASKDIALOGCONFIG cfg{};
    cfg.cbSize = sizeof(cfg);
    cfg.hInstance = GetModuleHandleW(nullptr);
    cfg.dwFlags = TDF_USE_COMMAND_LINKS | TDF_ALLOW_DIALOG_CANCELLATION | TDF_SIZE_TO_CONTENT;
    cfg.dwCommonButtons = TDCBF_CANCEL_BUTTON;
    cfg.pszWindowTitle = window_title.c_str();
    cfg.pszMainIcon = MAKEINTRESOURCEW(kFeatherIconId);
    cfg.pszMainInstruction = instruction.c_str();
    cfg.pszContent = content.c_str();
    cfg.cButtons = static_cast<UINT>(sizeof(buttons) / sizeof(buttons[0]));
    cfg.pButtons = buttons;
    cfg.nDefaultButton = default_button;
    cfg.pszFooter =
        L"Per-user install \u2014 no administrator privileges required. "
        L"Can be installed side-by-side with the other edition.";

    int selected = IDCANCEL;
    const HRESULT hr = TaskDialogIndirect(&cfg, &selected, nullptr, nullptr);
    if (FAILED(hr)) {
        return static_cast<uint32_t>(hr);
    }

    if (selected == kBtnInstallPrimary) {
        *out_choice = FEATHER_CHOICE_PRIMARY;
    } else if (selected == kBtnInstallSecondary) {
        *out_choice = FEATHER_CHOICE_SECONDARY;
    } else {
        *out_choice = FEATHER_CHOICE_CANCEL;
    }
    return ERROR_SUCCESS;
}

extern "C" uint32_t feather_ui_show_install_complete_dialog(
    const uint16_t* app_name,
    const uint16_t* install_dir,
    const uint16_t* app_version,
    const uint16_t* mode_label,
    int32_t was_reinstall,
    int32_t* out_launch) {
    if (!app_name || as_wide(app_name)[0] == L'\0' ||
        !install_dir || !app_version || !mode_label || !out_launch) {
        return ERROR_INVALID_PARAMETER;
    }
    *out_launch = 0;
    ensure_common_controls();

    const std::wstring name(as_wide(app_name));
    const std::wstring window_title = name + L" Setup";
    const std::wstring ver(as_wide(app_version));
    const std::wstring summary = was_reinstall
        ? (name + L" v" + ver + L" has been cleanly reinstalled.")
        : (name + L" v" + ver + L" has been installed successfully.");
    const std::wstring content =
        summary +
        L"\n\nFolder: " +
        as_wide(install_dir) +
        L"\nDefault mode: " +
        as_wide(mode_label);
    const std::wstring launch_label = L"Launch " + name;

    const TASKDIALOG_BUTTON buttons[] = {
        {kBtnLaunchBrowser, launch_label.c_str()},
    };

    TASKDIALOGCONFIG cfg{};
    cfg.cbSize = sizeof(cfg);
    cfg.hInstance = GetModuleHandleW(nullptr);
    cfg.dwFlags = TDF_ALLOW_DIALOG_CANCELLATION | TDF_SIZE_TO_CONTENT;
    cfg.dwCommonButtons = TDCBF_CLOSE_BUTTON;
    cfg.pszWindowTitle = window_title.c_str();
    cfg.pszMainIcon = MAKEINTRESOURCEW(kFeatherIconId);
    cfg.pszMainInstruction = was_reinstall ? L"Reinstallation complete" : L"Installation complete";
    cfg.pszContent = content.c_str();
    cfg.cButtons = 1;
    cfg.pButtons = buttons;
    cfg.nDefaultButton = kBtnLaunchBrowser;

    int selected = IDCLOSE;
    const HRESULT hr = TaskDialogIndirect(&cfg, &selected, nullptr, nullptr);
    if (FAILED(hr)) {
        return static_cast<uint32_t>(hr);
    }

    *out_launch = (selected == kBtnLaunchBrowser) ? 1 : 0;
    return ERROR_SUCCESS;
}

extern "C" uint32_t feather_ui_show_uninstall_confirm_dialog(
    const uint16_t* app_name,
    const uint16_t* install_dir,
    int32_t* out_confirmed) {
    if (!app_name || as_wide(app_name)[0] == L'\0' || !install_dir || !out_confirmed) {
        return ERROR_INVALID_PARAMETER;
    }
    *out_confirmed = 0;
    ensure_common_controls();

    const std::wstring name(as_wide(app_name));
    const std::wstring window_title = L"Uninstall " + name;
    const std::wstring instruction = L"Uninstall " + name + L"?";
    const std::wstring confirm_label = L"Uninstall " + name;
    const std::wstring content =
        L"This will remove " + name +
        L" binaries, Start Menu and Desktop shortcuts, "
        L"and its Windows Installed Apps registration from:\n" +
        as_wide(install_dir) +
        L"\n\nYour profile settings in %LOCALAPPDATA%\\Feather Lite / Feather Full will be kept.";

    const TASKDIALOG_BUTTON buttons[] = {
        {kBtnConfirmUninstall, confirm_label.c_str()},
    };

    TASKDIALOGCONFIG cfg{};
    cfg.cbSize = sizeof(cfg);
    cfg.hInstance = GetModuleHandleW(nullptr);
    cfg.dwFlags = TDF_ALLOW_DIALOG_CANCELLATION | TDF_SIZE_TO_CONTENT;
    cfg.dwCommonButtons = TDCBF_CANCEL_BUTTON;
    cfg.pszWindowTitle = window_title.c_str();
    cfg.pszMainIcon = MAKEINTRESOURCEW(kFeatherIconId);
    cfg.pszMainInstruction = instruction.c_str();
    cfg.pszContent = content.c_str();
    cfg.cButtons = 1;
    cfg.pButtons = buttons;
    cfg.nDefaultButton = IDCANCEL;

    int selected = IDCANCEL;
    const HRESULT hr = TaskDialogIndirect(&cfg, &selected, nullptr, nullptr);
    if (FAILED(hr)) {
        return static_cast<uint32_t>(hr);
    }

    *out_confirmed = (selected == kBtnConfirmUninstall) ? 1 : 0;
    return ERROR_SUCCESS;
}

extern "C" void feather_ui_show_uninstall_complete_dialog(const uint16_t* app_name) {
    ensure_common_controls();

    const std::wstring name =
        (app_name && as_wide(app_name)[0] != L'\0')
            ? std::wstring(as_wide(app_name))
            : std::wstring(L"Feather Browser");
    const std::wstring window_title = L"Uninstall " + name;
    const std::wstring instruction = name + L" has been uninstalled";

    TASKDIALOGCONFIG cfg{};
    cfg.cbSize = sizeof(cfg);
    cfg.hInstance = GetModuleHandleW(nullptr);
    cfg.dwFlags = TDF_ALLOW_DIALOG_CANCELLATION | TDF_SIZE_TO_CONTENT;
    cfg.dwCommonButtons = TDCBF_OK_BUTTON;
    cfg.pszWindowTitle = window_title.c_str();
    cfg.pszMainIcon = MAKEINTRESOURCEW(kFeatherIconId);
    cfg.pszMainInstruction = instruction.c_str();
    cfg.pszContent = L"Application files, shortcuts, and Installed Apps registration were removed.";

    int selected = IDOK;
    TaskDialogIndirect(&cfg, &selected, nullptr, nullptr);
}

extern "C" void feather_ui_show_error_dialog(
    const uint16_t* title,
    const uint16_t* message) {
    const wchar_t* wtitle = title ? as_wide(title) : L"Feather Browser Setup";
    const wchar_t* wmsg = message ? as_wide(message) : L"An unexpected error occurred.";
    ensure_common_controls();

    TASKDIALOGCONFIG cfg{};
    cfg.cbSize = sizeof(cfg);
    cfg.dwFlags = TDF_ALLOW_DIALOG_CANCELLATION | TDF_SIZE_TO_CONTENT;
    cfg.dwCommonButtons = TDCBF_OK_BUTTON;
    cfg.pszWindowTitle = wtitle;
    cfg.pszMainIcon = TD_ERROR_ICON;
    cfg.pszMainInstruction = L"Setup could not complete";
    cfg.pszContent = wmsg;

    int selected = IDOK;
    if (FAILED(TaskDialogIndirect(&cfg, &selected, nullptr, nullptr))) {
        MessageBoxW(nullptr, wmsg, wtitle, MB_OK | MB_ICONERROR);
    }
}

extern "C" uint32_t feather_launch_browser(
    const uint16_t* exe_path,
    const uint16_t* launch_args,
    const uint16_t* working_dir) {
    if (!exe_path || !working_dir) {
        return ERROR_INVALID_PARAMETER;
    }

    std::wstring cmdline = std::wstring(L"\"") + as_wide(exe_path) + L"\"";
    if (launch_args && as_wide(launch_args)[0] != L'\0') {
        cmdline += L" ";
        cmdline += as_wide(launch_args);
    }

    STARTUPINFOW si{};
    si.cb = sizeof(si);
    PROCESS_INFORMATION pi{};

    const BOOL ok = CreateProcessW(
        as_wide(exe_path),
        cmdline.data(),
        nullptr,
        nullptr,
        FALSE,
        0,
        nullptr,
        as_wide(working_dir),
        &si,
        &pi);
    if (!ok) {
        return static_cast<uint32_t>(GetLastError());
    }

    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    return ERROR_SUCCESS;
}

extern "C" uint32_t feather_schedule_self_delete(
    const uint16_t* install_dir,
    const uint16_t* uninstall_exe_path) {
    const wchar_t* wdir = as_wide(install_dir);
    const wchar_t* wexe = as_wide(uninstall_exe_path);
    if (has_unsafe_cmd_chars(wdir) || has_unsafe_cmd_chars(wexe)) {
        return ERROR_INVALID_NAME;
    }

    wchar_t sys_dir[MAX_PATH]{};
    const UINT sys_len = GetSystemDirectoryW(sys_dir, MAX_PATH);
    if (sys_len == 0 || sys_len >= MAX_PATH) {
        return ERROR_PATH_NOT_FOUND;
    }
    const std::wstring cmd_exe = std::wstring(sys_dir, sys_len) + L"\\cmd.exe";

    wchar_t temp_dir[MAX_PATH]{};
    const DWORD temp_len = GetTempPathW(MAX_PATH, temp_dir);
    const wchar_t* cwd = (temp_len > 0 && temp_len < MAX_PATH) ? temp_dir : sys_dir;

    // Wait briefly for this process to exit, delete uninstall.exe, and remove install_dir
    // only if empty (`rmdir` without `/S` refuses to touch unexpected user files).
    std::wstring cmdline =
        L"\"" + cmd_exe +
        L"\" /C for /L %I in (1,1,10) do @("
        L"del /F /Q \"" + wexe + L"\" >NUL 2>&1 & "
        L"rmdir \"" + wdir + L"\" >NUL 2>&1 & "
        L"if not exist \"" + wexe + L"\" (rmdir \"" + wdir + L"\" >NUL 2>&1 & exit 0) & "
        L"ping 127.0.0.1 -n 2 >NUL)";

    STARTUPINFOW si{};
    si.cb = sizeof(si);
    PROCESS_INFORMATION pi{};

    const BOOL ok = CreateProcessW(
        cmd_exe.c_str(),
        cmdline.data(),
        nullptr,
        nullptr,
        FALSE,
        CREATE_NO_WINDOW | DETACHED_PROCESS,
        nullptr,
        cwd,
        &si,
        &pi);
    if (!ok) {
        return static_cast<uint32_t>(GetLastError());
    }

    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    return ERROR_SUCCESS;
}
