// Feather native module: C ABI shared between the C++ implementation and the
// Rust shell (see src/native.rs for the matching declarations).
#pragma once

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// ---- Memory accounting -----------------------------------------------------

typedef struct FeatherMemStats {
    // Sum of private working sets: what Task Manager shows in "Memory".
    uint64_t private_working_set;
    // Sum of private commit charge (memory the processes have reserved).
    uint64_t private_commit;
    // Number of processes that were measured.
    uint32_t process_count;
} FeatherMemStats;

// Measures every process in the trees rooted at `roots` (the shell itself plus
// the WebView2 browser process and all of its renderer/GPU/utility children).
// Returns 1 on success, 0 if the process snapshot could not be taken.
int feather_mem_tree(const uint32_t* roots, size_t root_count, FeatherMemStats* out);

// Trims cold working-set pages (via Windows `EmptyWorkingSet`) across every
// process in the trees rooted at `roots`, skipping `exclude_pid` (when non-0).
// Returns the number of processes successfully trimmed.
uint32_t feather_trim_tree(const uint32_t* roots, size_t root_count, uint32_t exclude_pid);

// ---- Request blocker -------------------------------------------------------

// Adds domains from a text buffer. Accepts one domain per line or hosts-file
// lines ("0.0.0.0 ads.example.com"); '#' starts a comment. Returns how many
// new domains were added. Call before any page loads: the set is not locked.
size_t feather_blocker_load(const char* data, size_t len);

// Number of domains currently in the set.
size_t feather_blocker_count(void);

// Returns 1 if the host of this URL (UTF-16, NUL-terminated, as WebView2 hands
// it over) or any parent domain of it is in the set. Never allocates.
int feather_blocker_match_url(const wchar_t* url);

// ---- Single-instance IPC & Win32 Save-As dialog ----------------------------

typedef struct FeatherSingleInstance FeatherSingleInstance;

typedef void (*FeatherSingleInstanceCallback)(
    void* user_data,
    const uint8_t* payload_utf8,
    size_t payload_len);

int feather_single_instance_try_forward(
    const char* key_utf8,
    const char* payload_utf8,
    size_t payload_len);

FeatherSingleInstance* feather_single_instance_create(
    const char* key_utf8,
    void* main_hwnd,
    FeatherSingleInstanceCallback callback,
    void* user_data);

void feather_single_instance_destroy(FeatherSingleInstance* handle);

int feather_save_file_dialog(
    void* owner_hwnd,
    const uint8_t* default_name_utf8,
    size_t name_len,
    uint8_t* out_path_utf8,
    size_t out_cap,
    size_t* out_len);

#ifdef __cplusplus
}
#endif
