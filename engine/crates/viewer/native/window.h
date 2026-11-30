// C interface of the viewer's window. See window.cpp.

#ifndef FEATHER_VIEWER_WINDOW_H_
#define FEATHER_VIEWER_WINDOW_H_

#include <stdint.h>
#include <wchar.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct FvWindow FvWindow;

enum {
  FV_EVENT_PAINT = 1,       // The picture must be blitted again.
  FV_EVENT_RESIZE = 2,      // a, b: the new content size in device pixels.
  FV_EVENT_WHEEL = 3,       // a: wheel movement (120/notch); b, c: client x, y in device pixels.
  FV_EVENT_KEY = 4,         // a: virtual-key code; b: modifier mask (FV_MOD_*); c: 1 if auto-repeat.
  FV_EVENT_CLOSE = 5,       // The user asked to close the window.
  FV_EVENT_DPI = 6,         // a: the new dots per inch of the window's monitor.
  FV_EVENT_MOUSE_MOVE = 7,  // a, b: client x, y in device pixels.
  FV_EVENT_MOUSE_DOWN = 8,  // a, b: client x, y in device pixels; c: button (0=left, 1=middle,
                            // 2=right, 3=back, 4=forward) | modifier mask (FV_MOD_*) << 8.
  FV_EVENT_MOUSE_UP = 9,    // As FV_EVENT_MOUSE_DOWN.
  FV_EVENT_CHAR = 10,       // a: one UTF-16 code unit typed (a surrogate pair comes as two).
  FV_EVENT_KEY_UP = 11,     // a: virtual-key code; b: modifier mask (FV_MOD_*).
};

enum {
  FV_MOD_SHIFT = 1,
  FV_MOD_CTRL = 2,
  FV_MOD_ALT = 4,
  FV_MOD_META = 8,
};

enum {
  FV_CURSOR_ARROW = 0,
  FV_CURSOR_HAND = 1,
};

// For x and y: let Windows choose where the window goes.
#define FV_DEFAULT_POSITION (-2147483647 - 1)

typedef struct FvEvent {
  uint32_t kind;
  int32_t a;
  int32_t b;
  int32_t c;
} FvEvent;

// Opens a window whose content area is width by height at 96 dots per inch
// (larger on a scaled display). Null if it cannot be made. Every function
// below must be called on the thread that opened the window.
FvWindow* fv_window_open(const wchar_t* title, int x, int y, int width, int height, int visible);
void fv_window_close(FvWindow* window);
// The HWND.
void* fv_window_hwnd(FvWindow* window);
// The content size in device pixels.
void fv_window_client_size(FvWindow* window, int* width, int* height);
unsigned fv_window_dpi(FvWindow* window);
// Nonzero while the window cannot be seen: minimized, hidden or cloaked.
int fv_window_hidden(FvWindow* window);
void fv_window_set_title(FvWindow* window, const wchar_t* title);
void fv_window_set_cursor(FvWindow* window, int cursor);
// Handles pending window messages and writes the next event to `out`.
// Returns 1 with an event, or 0 when none came within wait_ms milliseconds
// (negative: wait without limit).
int fv_window_next_event(FvWindow* window, FvEvent* out, int wait_ms);

#ifdef __cplusplus
}
#endif

#endif  // FEATHER_VIEWER_WINDOW_H_
