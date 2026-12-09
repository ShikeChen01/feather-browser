// Pure-Win32 native browser toolbar, Start Page, and Settings panel for
// Feather Lite (`--engine feather --native-ui`, zero WebView2 processes).
#pragma once

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct FeatherToolbarHost FeatherToolbarHost;

// Callback invoked on the UI thread with a UTF-8 JSON command matching
// `App::on_ui` (`{"cmd":"..."}`) or a raw shortcut (`{"cmd":"key","vk":...}`).
typedef void (*FeatherToolbarUiCallback)(
    void* user_data,
    const uint8_t* utf8_json,
    size_t utf8_len);

enum FeatherTabStateCode {
    FEATHER_TAB_ACTIVE = 0,
    FEATHER_TAB_BACKGROUND = 1,
    FEATHER_TAB_SLEEPING = 2,
    FEATHER_TAB_UNLOADED = 3,
};

typedef struct FeatherToolbarTabDesc {
    uint32_t id;
    const uint8_t* title_utf8;
    size_t title_len;
    int32_t state;
    int32_t loading;
    int32_t audible;
} FeatherToolbarTabDesc;

typedef struct FeatherToolbarBookmarkDesc {
    const uint8_t* title_utf8;
    size_t title_len;
    const uint8_t* url_utf8;
    size_t url_len;
} FeatherToolbarBookmarkDesc;

typedef struct FeatherToolbarStr {
    const uint8_t* utf8;
    size_t len;
} FeatherToolbarStr;

typedef struct FeatherToolbarState {
    const FeatherToolbarTabDesc* tabs;
    size_t tab_count;
    uint32_t active_tab_id;
    const uint8_t* url_utf8;
    size_t url_len;
    const uint8_t* search_url_utf8;
    size_t search_url_len;
    const uint8_t* status_utf8;
    size_t status_len;
    const FeatherToolbarBookmarkDesc* bookmarks;
    size_t bookmark_count;
    const FeatherToolbarStr* suggestions;
    size_t suggestion_count;
    int32_t blank;
    int32_t settings_open;
    int32_t find_open;
    int32_t is_bookmarked;
    int32_t can_back;
    int32_t can_forward;
    int32_t loading;
    int32_t blocker_enabled;
    int32_t restore_session;
    int32_t is_webview2;
    uint32_t find_current;
    uint32_t find_total;
    uint32_t zoom_pct;
    uint32_t blocked_tab;
    uint64_t blocked_total;
    double memory_mb;
    double commit_mb;
    uint32_t process_count;
    uint64_t suspend_secs;
    uint64_t discard_secs;
    uint64_t budget_mb;
} FeatherToolbarState;

FeatherToolbarHost* feather_toolbar_create(
    void* parent_hwnd,
    int32_t x,
    int32_t y,
    int32_t width,
    int32_t height,
    FeatherToolbarUiCallback callback,
    void* user_data);

void feather_toolbar_destroy(FeatherToolbarHost* host);

void feather_toolbar_set_bounds(
    FeatherToolbarHost* host,
    int32_t x,
    int32_t y,
    int32_t width,
    int32_t height);

void feather_toolbar_set_visible(FeatherToolbarHost* host, int32_t visible);
void feather_toolbar_focus(FeatherToolbarHost* host);
void feather_toolbar_focus_address(FeatherToolbarHost* host);
void feather_toolbar_focus_find(FeatherToolbarHost* host);
void feather_toolbar_set_state(FeatherToolbarHost* host, const FeatherToolbarState* state);

#ifdef __cplusplus
}
#endif
