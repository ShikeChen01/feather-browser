#pragma once

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// Known folder IDs for `feather_get_known_folder`.
enum FeatherKnownFolder : int32_t {
    FEATHER_FOLDER_LOCAL_APPDATA = 0,
    FEATHER_FOLDER_START_MENU_PROGRAMS = 1,
    FEATHER_FOLDER_DESKTOP = 2,
};

// Edition identifiers passed to edition-aware UI dialogs.
enum FeatherEdition : int32_t {
    FEATHER_EDITION_LITE = 0,
    FEATHER_EDITION_FULL = 1,
};

// User selections returned by `feather_ui_show_install_dialog`.
// - Lite: PRIMARY = Pure Rust + native Win32 UI (`--engine feather --native-ui`),
//         SECONDARY = Rust Engine + HTML Toolbar (`--engine feather --webview-ui`).
// - Full: PRIMARY = 100% Web Compatibility WebView2 (`--engine webview2`),
//         SECONDARY = Feather Rust Engine (`--engine feather`).
enum FeatherInstallChoice : int32_t {
    FEATHER_CHOICE_CANCEL = 0,
    FEATHER_CHOICE_PRIMARY = 1,
    FEATHER_CHOICE_SECONDARY = 2,
};

// Existing installation status passed to `feather_ui_show_install_dialog`.
enum FeatherInstallStatus : int32_t {
    FEATHER_STATUS_FRESH = 0,
    FEATHER_STATUS_OLDER = 1,
    FEATHER_STATUS_WRONG = 2,
    FEATHER_STATUS_UP_TO_DATE = 3,
};

// Attaches to parent console only if standard output/error handles are not already valid.
void feather_attach_parent_console_if_needed(void);

// Decompresses an LZMS stream using Windows `cabinet.lib` (`CreateDecompressor`/`Decompress`).
// Returns 0 on success, or a Win32 error code on failure.
uint32_t feather_decompress_lzms(
    const uint8_t* src,
    size_t src_len,
    uint8_t* dst,
    size_t dst_len,
    size_t* out_len);

// Resolves a Windows Known Folder path into `out_buf` (UTF-16, NUL-terminated).
// Returns 0 on success, or an HRESULT/Win32 error code on failure.
uint32_t feather_get_known_folder(
    int32_t folder_id,
    uint16_t* out_buf,
    size_t out_cap,
    size_t* out_len);

// Creates a Windows `.lnk` Shell shortcut via `IShellLinkW` + `IPersistFile`.
// Returns 0 on success, or a non-zero HRESULT/error code on failure.
uint32_t feather_create_shortcut(
    const uint16_t* lnk_path,
    const uint16_t* target_path,
    const uint16_t* arguments,
    const uint16_t* working_dir,
    const uint16_t* icon_path,
    int32_t icon_index,
    const uint16_t* description);

// Registers the given Feather edition in HKCU Installed Apps / Add or Remove Programs
// under `reg_subkey` with DisplayName `app_name`.
// Returns 0 on success, or a Win32 error code on failure.
uint32_t feather_register_uninstall(
    const uint16_t* reg_subkey,
    const uint16_t* app_name,
    const uint16_t* install_dir,
    const uint16_t* display_version,
    const uint16_t* payload_sha256,
    uint32_t estimated_size_kb);

// Queries the HKCU Installed Apps registration under `reg_subkey`.
// Returns 0 on success, ERROR_FILE_NOT_FOUND (2) if not registered, or a Win32 error code.
// Missing individual registry values produce empty strings (`out_*_len = 0`).
uint32_t feather_query_installed_app(
    const uint16_t* reg_subkey,
    uint16_t* out_version_buf,
    size_t out_version_cap,
    size_t* out_version_len,
    uint16_t* out_install_dir_buf,
    size_t out_install_dir_cap,
    size_t* out_install_dir_len,
    uint16_t* out_payload_sha256_buf,
    size_t out_payload_sha256_cap,
    size_t* out_payload_sha256_len);

// Detects whether Microsoft Edge WebView2 Evergreen Runtime is installed on this PC.
// Checks HKLM (WOW6432Node + native) and HKCU client registry keys for GUID
// `{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}`. Returns 0 if installed (writing the
// version string into `out_ver_buf`), or ERROR_FILE_NOT_FOUND (2) if missing.
uint32_t feather_detect_webview2_runtime(
    uint16_t* out_ver_buf,
    size_t out_ver_cap,
    size_t* out_ver_len);

// Removes the HKCU Installed Apps / Add or Remove Programs registration at `reg_subkey`.
// Succeeds (returns 0) even if the key does not exist.
uint32_t feather_unregister_uninstall(const uint16_t* reg_subkey);

// Gracefully closes (`WM_CLOSE`) and, if still running after `timeout_ms`, terminates
// any `feather.exe` or `feather-viewer.exe` processes whose executable resides inside
// `dir_path`. Writes the number of stopped processes to `out_stopped_count` (if non-null).
// Returns 0 on success, or a Win32 error code if process enumeration fails.
uint32_t feather_stop_running_processes(
    const uint16_t* dir_path,
    uint32_t timeout_ms,
    uint32_t* out_stopped_count);

// Shows the modern edition-aware Windows TaskDialog install/reinstall prompt.
// Returns 0 on success; writes one of `FeatherInstallChoice` to `out_choice`.
uint32_t feather_ui_show_install_dialog(
    const uint16_t* app_name,
    int32_t edition,
    const uint16_t* install_dir,
    const uint16_t* app_version,
    int32_t install_status,
    const uint16_t* status_summary,
    int32_t* out_choice);

// Shows the post-install/reinstall TaskDialog with "Launch <app_name>" and "Close".
// Returns 0 on success; sets `*out_launch = 1` if Launch was clicked.
uint32_t feather_ui_show_install_complete_dialog(
    const uint16_t* app_name,
    const uint16_t* install_dir,
    const uint16_t* app_version,
    const uint16_t* mode_label,
    int32_t was_reinstall,
    int32_t* out_launch);

// Shows the uninstall confirmation TaskDialog for `app_name`.
// Returns 0 on success; sets `*out_confirmed = 1` if Uninstall was confirmed.
uint32_t feather_ui_show_uninstall_confirm_dialog(
    const uint16_t* app_name,
    const uint16_t* install_dir,
    int32_t* out_confirmed);

// Shows the uninstall completion TaskDialog for `app_name`.
void feather_ui_show_uninstall_complete_dialog(const uint16_t* app_name);

// Shows an error TaskDialog (falling back to MessageBoxW if needed).
void feather_ui_show_error_dialog(
    const uint16_t* title,
    const uint16_t* message);

// Launches `<exe_path> <launch_args>` in `working_dir`.
// Returns 0 on success, or a Win32 error code on failure.
uint32_t feather_launch_browser(
    const uint16_t* exe_path,
    const uint16_t* launch_args,
    const uint16_t* working_dir);

// Schedules clean hidden background deletion of `uninstall_exe_path` and empty `install_dir`.
// Returns 0 on success, or a Win32 error code on failure.
uint32_t feather_schedule_self_delete(
    const uint16_t* install_dir,
    const uint16_t* uninstall_exe_path);

#ifdef __cplusplus
}
#endif
