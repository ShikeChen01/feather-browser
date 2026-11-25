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
  FV_EVENT_PAINT = 1,   // The picture must be blitted again.
  FV_EVENT_RESIZE = 2,  // a, b: the new content size in device pixels.
  FV_EVENT_WHEEL = 3,   // a: wheel movement, 120 per notch, positive away from the user.
  FV_EVENT_KEY = 4,     // a: the virtual-key code.
  FV_EVENT_CLOSE = 5,   // The user asked to close the window.
  FV_EVENT_DPI = 6,     // a: the new dots per inch of the window's monitor.
};

// For x and y: let Windows choose where the window goes.
#define FV_DEFAULT_POSITION (-2147483647 - 1)

typedef struct FvEvent {
  uint32_t kind;
  int32_t a;
  int32_t b;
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
void fv_window_set_title(FvWindow* window, const wchar_t* title);
// Handles pending window messages and writes the next event to `out`.
// Returns 1 with an event, or 0 when none came within wait_ms milliseconds
// (negative: wait without limit).
int fv_window_next_event(FvWindow* window, FvEvent* out, int wait_ms);

#ifdef __cplusplus
}
#endif

#endif  // FEATHER_VIEWER_WINDOW_H_
