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

#include <cstring>
#include <string>

namespace {

constexpr wchar_t kUninstallSubkey[] =
    L"Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\FeatherBrowser";
constexpr WORD kFeatherIconId = 1;

constexpr int kBtnInstallRust = 1001;
constexpr int kBtnInstallWebView2 = 1002;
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
    const uint16_t* install_dir,
    const uint16_t* display_version,
    uint32_t estimated_size_kb) {
    if (!install_dir || !display_version) {
        return ERROR_INVALID_PARAMETER;
    }

    HKEY key = nullptr;
    LONG rc = RegCreateKeyExW(
        HKEY_CURRENT_USER,
        kUninstallSubkey,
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

    const std::wstring dir(as_wide(install_dir));
    const std::wstring version(as_wide(display_version));
    const std::wstring display_icon = dir + L"\\feather.exe,0";
    const std::wstring uninstall_cmd = L"\"" + dir + L"\\uninstall.exe\" --uninstall";
    const std::wstring quiet_uninstall_cmd = L"\"" + dir + L"\\uninstall.exe\" --uninstall --silent";

    if (rc == ERROR_SUCCESS) rc = reg_set_string(key, L"DisplayName", L"Feather Browser");
    if (rc == ERROR_SUCCESS) rc = reg_set_string(key, L"DisplayVersion", version);
    if (rc == ERROR_SUCCESS) rc = reg_set_string(key, L"Publisher", L"Feather Browser");
    if (rc == ERROR_SUCCESS) rc = reg_set_string(key, L"InstallLocation", dir);
    if (rc == ERROR_SUCCESS) rc = reg_set_string(key, L"DisplayIcon", display_icon);
    if (rc == ERROR_SUCCESS) rc = reg_set_string(key, L"UninstallString", uninstall_cmd);
    if (rc == ERROR_SUCCESS) rc = reg_set_string(key, L"QuietUninstallString", quiet_uninstall_cmd);
    if (rc == ERROR_SUCCESS) rc = reg_set_dword(key, L"EstimatedSize", estimated_size_kb);
    if (rc == ERROR_SUCCESS) rc = reg_set_dword(key, L"NoModify", 1);
    if (rc == ERROR_SUCCESS) rc = reg_set_dword(key, L"NoRepair", 1);

    RegCloseKey(key);
    return static_cast<uint32_t>(rc);
}

extern "C" uint32_t feather_unregister_uninstall(void) {
    const LONG rc = RegDeleteTreeW(HKEY_CURRENT_USER, kUninstallSubkey);
    if (rc == ERROR_SUCCESS || rc == ERROR_FILE_NOT_FOUND || rc == ERROR_PATH_NOT_FOUND) {
        return ERROR_SUCCESS;
    }
    return static_cast<uint32_t>(rc);
}

extern "C" uint32_t feather_ui_show_install_dialog(
    const uint16_t* install_dir,
    int32_t* out_choice) {
    if (!install_dir || !out_choice) {
        return ERROR_INVALID_PARAMETER;
    }
    *out_choice = FEATHER_CHOICE_CANCEL;
    ensure_common_controls();

    const std::wstring content =
        std::wstring(
            L"A lightweight, memory-efficient Windows browser with Feather's own sandboxed "
            L"Rust engine (~15 MiB/tab) and WebView2 fallback.\n\nInstall location:\n") +
        as_wide(install_dir);

    const TASKDIALOG_BUTTON buttons[] = {
        {
            kBtnInstallRust,
            L"Install Feather Browser (Rust Engine)\n"
            L"Recommended \u2014 sandboxed pure-Rust engine (~15 MiB/tab) with Start Menu & Desktop shortcuts",
        },
        {
            kBtnInstallWebView2,
            L"Install Feather Browser (WebView2 Engine)\n"
            L"Uses Windows WebView2 runtime as default engine with Start Menu & Desktop shortcuts",
        },
    };

    TASKDIALOGCONFIG cfg{};
    cfg.cbSize = sizeof(cfg);
    cfg.hInstance = GetModuleHandleW(nullptr);
    cfg.dwFlags = TDF_USE_COMMAND_LINKS | TDF_ALLOW_DIALOG_CANCELLATION | TDF_SIZE_TO_CONTENT;
    cfg.dwCommonButtons = TDCBF_CANCEL_BUTTON;
    cfg.pszWindowTitle = L"Feather Browser Setup";
    cfg.pszMainIcon = MAKEINTRESOURCEW(kFeatherIconId);
    cfg.pszMainInstruction = L"Choose your default engine to install Feather Browser";
    cfg.pszContent = content.c_str();
    cfg.cButtons = static_cast<UINT>(sizeof(buttons) / sizeof(buttons[0]));
    cfg.pButtons = buttons;
    cfg.nDefaultButton = kBtnInstallRust;
    cfg.pszFooter = L"Per-user install \u2014 no administrator privileges required.";

    int selected = IDCANCEL;
    const HRESULT hr = TaskDialogIndirect(&cfg, &selected, nullptr, nullptr);
    if (FAILED(hr)) {
        return static_cast<uint32_t>(hr);
    }

    if (selected == kBtnInstallRust) {
        *out_choice = FEATHER_CHOICE_RUST_ENGINE;
    } else if (selected == kBtnInstallWebView2) {
        *out_choice = FEATHER_CHOICE_WEBVIEW2_ENGINE;
    } else {
        *out_choice = FEATHER_CHOICE_CANCEL;
    }
    return ERROR_SUCCESS;
}

extern "C" uint32_t feather_ui_show_install_complete_dialog(
    const uint16_t* install_dir,
    const uint16_t* engine_label,
    int32_t* out_launch) {
    if (!install_dir || !engine_label || !out_launch) {
        return ERROR_INVALID_PARAMETER;
    }
    *out_launch = 0;
    ensure_common_controls();

    const std::wstring content =
        std::wstring(L"Feather Browser has been installed successfully.\n\nFolder: ") +
        as_wide(install_dir) +
        L"\nDefault engine: " +
        as_wide(engine_label);

    const TASKDIALOG_BUTTON buttons[] = {
        {kBtnLaunchBrowser, L"Launch Feather Browser"},
    };

    TASKDIALOGCONFIG cfg{};
    cfg.cbSize = sizeof(cfg);
    cfg.hInstance = GetModuleHandleW(nullptr);
    cfg.dwFlags = TDF_ALLOW_DIALOG_CANCELLATION | TDF_SIZE_TO_CONTENT;
    cfg.dwCommonButtons = TDCBF_CLOSE_BUTTON;
    cfg.pszWindowTitle = L"Feather Browser Setup";
    cfg.pszMainIcon = MAKEINTRESOURCEW(kFeatherIconId);
    cfg.pszMainInstruction = L"Installation complete";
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
    const uint16_t* install_dir,
    int32_t* out_confirmed) {
    if (!install_dir || !out_confirmed) {
        return ERROR_INVALID_PARAMETER;
    }
    *out_confirmed = 0;
    ensure_common_controls();

    const std::wstring content =
        std::wstring(
            L"This will remove Feather Browser binaries, Start Menu and Desktop shortcuts, "
            L"and its Windows Installed Apps registration from:\n") +
        as_wide(install_dir) +
        L"\n\nYour profile settings in %LOCALAPPDATA%\\Feather will be kept.";

    const TASKDIALOG_BUTTON buttons[] = {
        {kBtnConfirmUninstall, L"Uninstall Feather Browser"},
    };

    TASKDIALOGCONFIG cfg{};
    cfg.cbSize = sizeof(cfg);
    cfg.hInstance = GetModuleHandleW(nullptr);
    cfg.dwFlags = TDF_ALLOW_DIALOG_CANCELLATION | TDF_SIZE_TO_CONTENT;
    cfg.dwCommonButtons = TDCBF_CANCEL_BUTTON;
    cfg.pszWindowTitle = L"Uninstall Feather Browser";
    cfg.pszMainIcon = MAKEINTRESOURCEW(kFeatherIconId);
    cfg.pszMainInstruction = L"Uninstall Feather Browser?";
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

extern "C" void feather_ui_show_uninstall_complete_dialog(void) {
    ensure_common_controls();

    TASKDIALOGCONFIG cfg{};
    cfg.cbSize = sizeof(cfg);
    cfg.hInstance = GetModuleHandleW(nullptr);
    cfg.dwFlags = TDF_ALLOW_DIALOG_CANCELLATION | TDF_SIZE_TO_CONTENT;
    cfg.dwCommonButtons = TDCBF_OK_BUTTON;
    cfg.pszWindowTitle = L"Uninstall Feather Browser";
    cfg.pszMainIcon = MAKEINTRESOURCEW(kFeatherIconId);
    cfg.pszMainInstruction = L"Feather Browser has been uninstalled";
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
    const uint16_t* engine_arg,
    const uint16_t* working_dir) {
    if (!exe_path || !engine_arg || !working_dir) {
        return ERROR_INVALID_PARAMETER;
    }

    std::wstring cmdline =
        std::wstring(L"\"") + as_wide(exe_path) + L"\" --engine " + as_wide(engine_arg);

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
