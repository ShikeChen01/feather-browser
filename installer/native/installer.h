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

// User selections returned by `feather_ui_show_install_dialog`.
enum FeatherInstallChoice : int32_t {
    FEATHER_CHOICE_CANCEL = 0,
    FEATHER_CHOICE_RUST_ENGINE = 1,
    FEATHER_CHOICE_WEBVIEW2_ENGINE = 2,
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

// Registers Feather Browser in HKCU Installed Apps / Add or Remove Programs.
// Returns 0 on success, or a Win32 error code on failure.
uint32_t feather_register_uninstall(
    const uint16_t* install_dir,
    const uint16_t* display_version,
    uint32_t estimated_size_kb);

// Removes the HKCU Installed Apps / Add or Remove Programs registration.
// Succeeds (returns 0) even if the key does not exist.
uint32_t feather_unregister_uninstall(void);

// Shows the modern Windows TaskDialog install prompt.
// Returns 0 on success; writes one of `FeatherInstallChoice` to `out_choice`.
uint32_t feather_ui_show_install_dialog(
    const uint16_t* install_dir,
    int32_t* out_choice);

// Shows the post-install TaskDialog with "Launch Feather Browser" and "Close".
// Returns 0 on success; sets `*out_launch = 1` if Launch was clicked.
uint32_t feather_ui_show_install_complete_dialog(
    const uint16_t* install_dir,
    const uint16_t* engine_label,
    int32_t* out_launch);

// Shows the uninstall confirmation TaskDialog.
// Returns 0 on success; sets `*out_confirmed = 1` if Uninstall was confirmed.
uint32_t feather_ui_show_uninstall_confirm_dialog(
    const uint16_t* install_dir,
    int32_t* out_confirmed);

// Shows the uninstall completion TaskDialog.
void feather_ui_show_uninstall_complete_dialog(void);

// Shows an error TaskDialog (falling back to MessageBoxW if needed).
void feather_ui_show_error_dialog(
    const uint16_t* title,
    const uint16_t* message);

// Launches `<exe_path> --engine <engine_arg>` in `working_dir`.
// Returns 0 on success, or a Win32 error code on failure.
uint32_t feather_launch_browser(
    const uint16_t* exe_path,
    const uint16_t* engine_arg,
    const uint16_t* working_dir);

// Schedules clean hidden background deletion of `uninstall_exe_path` and empty `install_dir`.
// Returns 0 on success, or a Win32 error code on failure.
uint32_t feather_schedule_self_delete(
    const uint16_t* install_dir,
    const uint16_t* uninstall_exe_path);

#ifdef __cplusplus
}
#endif
