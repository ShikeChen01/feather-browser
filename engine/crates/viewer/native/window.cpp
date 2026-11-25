// A plain top-level window for the viewer: it shows a picture the Rust side
// blits into it and reports what the user does (resize, wheel, keys, close)
// as a queue of events. Nothing here knows about pages.

#include "window.h"

#include <windows.h>
#include <windowsx.h>

#include <deque>
#include <new>

struct FvWindow {
  HWND hwnd = nullptr;
  std::deque<FvEvent> events;
  bool closed = false;
};

namespace {

const wchar_t kClassName[] = L"FeatherViewerWindow";

void push(FvWindow* window, uint32_t kind, int32_t a = 0, int32_t b = 0) {
  // A burst of the same kind of event (resizing, wheel) keeps only the news:
  // sizes replace each other, wheel movement adds up.
  if (!window->events.empty() && window->events.back().kind == kind) {
    FvEvent& last = window->events.back();
    if (kind == FV_EVENT_RESIZE) {
      last.a = a;
      last.b = b;
      return;
    }
    if (kind == FV_EVENT_WHEEL) {
      last.a += a;
      return;
    }
    if (kind == FV_EVENT_PAINT) return;
  }
  try {
    window->events.push_back(FvEvent{kind, a, b});
  } catch (const std::bad_alloc&) {
    // An event is lost; the window stays usable.
  }
}

LRESULT CALLBACK proc(HWND hwnd, UINT message, WPARAM wparam, LPARAM lparam) {
  auto* window = reinterpret_cast<FvWindow*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
  if (!window) return DefWindowProcW(hwnd, message, wparam, lparam);
  switch (message) {
    case WM_PAINT:
      // The picture is blitted by the Rust side when it sees the event.
      ValidateRect(hwnd, nullptr);
      push(window, FV_EVENT_PAINT);
      return 0;
    case WM_ERASEBKGND:
      return 1;  // The picture covers everything; erasing first would flicker.
    case WM_SIZE:
      if (wparam != SIZE_MINIMIZED) push(window, FV_EVENT_RESIZE, LOWORD(lparam), HIWORD(lparam));
      return 0;
    case WM_MOUSEWHEEL:
      push(window, FV_EVENT_WHEEL, GET_WHEEL_DELTA_WPARAM(wparam));
      return 0;
    case WM_KEYDOWN:
      push(window, FV_EVENT_KEY, static_cast<int32_t>(wparam));
      return 0;
    case WM_DPICHANGED: {
      const RECT* suggested = reinterpret_cast<const RECT*>(lparam);
      SetWindowPos(hwnd, nullptr, suggested->left, suggested->top, suggested->right - suggested->left,
                   suggested->bottom - suggested->top, SWP_NOZORDER | SWP_NOACTIVATE);
      push(window, FV_EVENT_DPI, HIWORD(wparam));
      return 0;
    }
    case WM_CLOSE:
      window->closed = true;
      push(window, FV_EVENT_CLOSE);
      return 0;  // The Rust side destroys the window when it is done.
    default:
      return DefWindowProcW(hwnd, message, wparam, lparam);
  }
}

bool register_class() {
  static ATOM atom = 0;
  if (atom) return true;
  WNDCLASSEXW cls = {};
  cls.cbSize = sizeof(cls);
  cls.lpfnWndProc = proc;
  cls.hInstance = GetModuleHandleW(nullptr);
  cls.hCursor = LoadCursorW(nullptr, IDC_ARROW);
  cls.lpszClassName = kClassName;
  atom = RegisterClassExW(&cls);
  return atom != 0;
}

}  // namespace

extern "C" FvWindow* fv_window_open(const wchar_t* title, int x, int y, int width, int height, int visible) {
  // Per-monitor awareness: one picture pixel is one screen pixel at any
  // display scale. Fails harmlessly if the process already chose.
  SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
  if (!title || width <= 0 || height <= 0 || !register_class()) return nullptr;
  auto* window = new (std::nothrow) FvWindow();
  if (!window) return nullptr;

  const DWORD style = WS_OVERLAPPEDWINDOW;
  const bool placed = x != FV_DEFAULT_POSITION && y != FV_DEFAULT_POSITION;
  // Created small, then sized for the monitor it landed on: the scale of
  // that monitor decides how many pixels the wanted content area is.
  HWND hwnd = CreateWindowExW(0, kClassName, title, style, placed ? x : CW_USEDEFAULT, placed ? y : CW_USEDEFAULT,
                              200, 200, nullptr, nullptr, GetModuleHandleW(nullptr), nullptr);
  if (!hwnd) {
    delete window;
    return nullptr;
  }
  window->hwnd = hwnd;
  const UINT dpi = GetDpiForWindow(hwnd);
  RECT frame = {0, 0, MulDiv(width, dpi, 96), MulDiv(height, dpi, 96)};
  AdjustWindowRectExForDpi(&frame, style, FALSE, 0, dpi);
  SetWindowPos(hwnd, nullptr, 0, 0, frame.right - frame.left, frame.bottom - frame.top,
               SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
  // From here on the window procedure records events.
  SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(window));
  if (visible) {
    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    UpdateWindow(hwnd);
  }
  return window;
}

extern "C" void fv_window_close(FvWindow* window) {
  if (!window) return;
  if (window->hwnd) {
    SetWindowLongPtrW(window->hwnd, GWLP_USERDATA, 0);
    DestroyWindow(window->hwnd);
  }
  delete window;
}

extern "C" void* fv_window_hwnd(FvWindow* window) { return window ? window->hwnd : nullptr; }

extern "C" void fv_window_client_size(FvWindow* window, int* width, int* height) {
  RECT client = {};
  if (window && window->hwnd) GetClientRect(window->hwnd, &client);
  if (width) *width = client.right;
  if (height) *height = client.bottom;
}

extern "C" unsigned fv_window_dpi(FvWindow* window) {
  const UINT dpi = window && window->hwnd ? GetDpiForWindow(window->hwnd) : 0;
  return dpi ? dpi : 96;
}

extern "C" void fv_window_set_title(FvWindow* window, const wchar_t* title) {
  if (window && window->hwnd && title) SetWindowTextW(window->hwnd, title);
}

extern "C" int fv_window_next_event(FvWindow* window, FvEvent* out, int wait_ms) {
  if (!window || !out) return 0;
  const ULONGLONG deadline = wait_ms < 0 ? 0 : GetTickCount64() + static_cast<ULONGLONG>(wait_ms);
  for (;;) {
    MSG message;
    while (PeekMessageW(&message, nullptr, 0, 0, PM_REMOVE)) {
      TranslateMessage(&message);
      DispatchMessageW(&message);
    }
    if (!window->events.empty()) {
      *out = window->events.front();
      window->events.pop_front();
      return 1;
    }
    // Sleep until a message arrives, or until the caller's time is up.
    DWORD timeout = INFINITE;
    if (wait_ms >= 0) {
      const ULONGLONG now = GetTickCount64();
      if (now >= deadline) return 0;
      timeout = static_cast<DWORD>(deadline - now);
    }
    MsgWaitForMultipleObjectsEx(0, nullptr, timeout, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
  }
}
