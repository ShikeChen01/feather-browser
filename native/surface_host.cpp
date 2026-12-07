// Lightweight Win32 child HWND framebuffer host for Feather's sandboxed Rust
// engine (`--engine feather`).
//
// Receives straight-alpha RGBA8888 frames directly from `SandboxedTab`'s shared
// memory slot (zero intermediate PNG encoding), converts them to top-down
// BGRA32 for GDI `StretchDIBits`, manages cursor hints, and forwards mouse,
// wheel, keyboard, and text-input messages back to the Rust event loop.

#include "feather_native.h"

#define UNICODE
#define _UNICODE
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <windowsx.h>

#include <new>

struct FeatherSurfaceHost {
    HWND hwnd = nullptr;
    HCURSOR cursor = nullptr;
    FeatherSurfaceCallback callback = nullptr;
    void* user_data = nullptr;
    uint8_t* bgra = nullptr;
    size_t bgra_cap = 0;
    size_t bgra_len = 0;
    uint32_t frame_w = 0;
    uint32_t frame_h = 0;
};

namespace {

constexpr wchar_t kSurfaceClassName[] = L"FeatherEngineSurfaceHost";
constexpr uint32_t kMaxSurfaceDimension = 8192;

int32_t query_modifiers() {
    int32_t mods = 0;
    if (GetKeyState(VK_SHIFT) & 0x8000) mods |= FEATHER_MOD_SHIFT;
    if (GetKeyState(VK_CONTROL) & 0x8000) mods |= FEATHER_MOD_CTRL;
    if (GetKeyState(VK_MENU) & 0x8000) mods |= FEATHER_MOD_ALT;
    if ((GetKeyState(VK_LWIN) | GetKeyState(VK_RWIN)) & 0x8000) mods |= FEATHER_MOD_META;
    return mods;
}

void emit_event(
    FeatherSurfaceHost* host,
    uint32_t kind,
    int32_t x,
    int32_t y,
    int32_t a,
    int32_t b,
    int32_t c) {
    if (!host || !host->callback) return;
    FeatherSurfaceEvent ev{};
    ev.kind = kind;
    ev.x = x;
    ev.y = y;
    ev.a = a;
    ev.b = b;
    ev.c = c;
    host->callback(host->user_data, &ev);
}

void paint_surface(FeatherSurfaceHost* host, HWND hwnd) {
    PAINTSTRUCT ps{};
    HDC hdc = BeginPaint(hwnd, &ps);
    RECT rc{};
    GetClientRect(hwnd, &rc);
    const int dst_w = rc.right - rc.left;
    const int dst_h = rc.bottom - rc.top;
    if (hdc && dst_w > 0 && dst_h > 0) {
        if (host->bgra && host->bgra_len > 0 && host->frame_w > 0 && host->frame_h > 0) {
            BITMAPINFO bmi{};
            bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
            bmi.bmiHeader.biWidth = static_cast<LONG>(host->frame_w);
            // Negative height selects a top-down DIB matching RGBA8888 row order.
            bmi.bmiHeader.biHeight = -static_cast<LONG>(host->frame_h);
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB;
            SetStretchBltMode(hdc, COLORONCOLOR);
            StretchDIBits(
                hdc,
                0,
                0,
                dst_w,
                dst_h,
                0,
                0,
                static_cast<int>(host->frame_w),
                static_cast<int>(host->frame_h),
                host->bgra,
                &bmi,
                DIB_RGB_COLORS,
                SRCCOPY);
        } else {
            HBRUSH bg = reinterpret_cast<HBRUSH>(GetStockObject(WHITE_BRUSH));
            FillRect(hdc, &rc, bg);
        }
    }
    EndPaint(hwnd, &ps);
}

LRESULT CALLBACK surface_wnd_proc(HWND hwnd, UINT message, WPARAM wparam, LPARAM lparam) {
    auto* host = reinterpret_cast<FeatherSurfaceHost*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    if (!host) return DefWindowProcW(hwnd, message, wparam, lparam);

    switch (message) {
        case WM_PAINT:
            paint_surface(host, hwnd);
            return 0;
        case WM_ERASEBKGND:
            return 1;
        case WM_SETCURSOR:
            if (LOWORD(lparam) == HTCLIENT && host->cursor) {
                SetCursor(host->cursor);
                return TRUE;
            }
            return DefWindowProcW(hwnd, message, wparam, lparam);
        case WM_MOUSEMOVE:
            emit_event(
                host,
                FEATHER_SURFACE_MOUSE_MOVE,
                GET_X_LPARAM(lparam),
                GET_Y_LPARAM(lparam),
                0,
                query_modifiers(),
                0);
            return 0;
        case WM_LBUTTONDOWN:
            SetFocus(hwnd);
            SetCapture(hwnd);
            emit_event(
                host,
                FEATHER_SURFACE_MOUSE_DOWN,
                GET_X_LPARAM(lparam),
                GET_Y_LPARAM(lparam),
                0,
                query_modifiers(),
                0);
            return 0;
        case WM_LBUTTONUP:
            if (GetCapture() == hwnd) ReleaseCapture();
            emit_event(
                host,
                FEATHER_SURFACE_MOUSE_UP,
                GET_X_LPARAM(lparam),
                GET_Y_LPARAM(lparam),
                0,
                query_modifiers(),
                0);
            return 0;
        case WM_MBUTTONDOWN:
            SetFocus(hwnd);
            emit_event(
                host,
                FEATHER_SURFACE_MOUSE_DOWN,
                GET_X_LPARAM(lparam),
                GET_Y_LPARAM(lparam),
                1,
                query_modifiers(),
                0);
            return 0;
        case WM_MBUTTONUP:
            emit_event(
                host,
                FEATHER_SURFACE_MOUSE_UP,
                GET_X_LPARAM(lparam),
                GET_Y_LPARAM(lparam),
                1,
                query_modifiers(),
                0);
            return 0;
        case WM_RBUTTONDOWN:
            SetFocus(hwnd);
            emit_event(
                host,
                FEATHER_SURFACE_MOUSE_DOWN,
                GET_X_LPARAM(lparam),
                GET_Y_LPARAM(lparam),
                2,
                query_modifiers(),
                0);
            return 0;
        case WM_RBUTTONUP:
            emit_event(
                host,
                FEATHER_SURFACE_MOUSE_UP,
                GET_X_LPARAM(lparam),
                GET_Y_LPARAM(lparam),
                2,
                query_modifiers(),
                0);
            return 0;
        case WM_MOUSEWHEEL: {
            POINT pt{GET_X_LPARAM(lparam), GET_Y_LPARAM(lparam)};
            ScreenToClient(hwnd, &pt);
            emit_event(
                host,
                FEATHER_SURFACE_WHEEL,
                pt.x,
                pt.y,
                GET_WHEEL_DELTA_WPARAM(wparam),
                query_modifiers(),
                0);
            return 0;
        }
        case WM_MOUSEHWHEEL: {
            POINT pt{GET_X_LPARAM(lparam), GET_Y_LPARAM(lparam)};
            ScreenToClient(hwnd, &pt);
            emit_event(
                host,
                FEATHER_SURFACE_WHEEL,
                pt.x,
                pt.y,
                GET_WHEEL_DELTA_WPARAM(wparam),
                query_modifiers(),
                1);
            return 0;
        }
        case WM_KEYDOWN:
            emit_event(
                host,
                FEATHER_SURFACE_KEY_DOWN,
                0,
                0,
                static_cast<int32_t>(wparam & 0xFFFFu),
                query_modifiers(),
                (lparam & (static_cast<LPARAM>(1) << 30)) ? 1 : 0);
            return 0;
        case WM_KEYUP:
            emit_event(
                host,
                FEATHER_SURFACE_KEY_UP,
                0,
                0,
                static_cast<int32_t>(wparam & 0xFFFFu),
                query_modifiers(),
                0);
            return 0;
        case WM_SYSKEYDOWN:
            // Forward browser navigation/address shortcuts (Alt+Left, Alt+Right,
            // Alt+D) while leaving Alt+F4 and system menus to DefWindowProcW.
            if (wparam == VK_LEFT || wparam == VK_RIGHT || wparam == 'D') {
                emit_event(
                    host,
                    FEATHER_SURFACE_KEY_DOWN,
                    0,
                    0,
                    static_cast<int32_t>(wparam & 0xFFFFu),
                    query_modifiers() | FEATHER_MOD_ALT,
                    (lparam & (static_cast<LPARAM>(1) << 30)) ? 1 : 0);
                return 0;
            }
            return DefWindowProcW(hwnd, message, wparam, lparam);
        case WM_CHAR:
            emit_event(
                host,
                FEATHER_SURFACE_CHAR,
                0,
                0,
                static_cast<int32_t>(wparam & 0xFFFFu),
                query_modifiers(),
                0);
            return 0;
        default:
            return DefWindowProcW(hwnd, message, wparam, lparam);
    }
}

bool ensure_surface_class() {
    static ATOM atom = 0;
    if (atom != 0) return true;
    WNDCLASSEXW cls{};
    cls.cbSize = sizeof(cls);
    cls.style = CS_HREDRAW | CS_VREDRAW;
    cls.lpfnWndProc = surface_wnd_proc;
    cls.hInstance = GetModuleHandleW(nullptr);
    cls.hCursor = LoadCursorW(nullptr, IDC_ARROW);
    cls.lpszClassName = kSurfaceClassName;
    atom = RegisterClassExW(&cls);
    return atom != 0 || GetLastError() == ERROR_CLASS_ALREADY_EXISTS;
}

HCURSOR cursor_handle_for(int cursor) {
    switch (cursor) {
        case FEATHER_CURSOR_POINTER:
            return LoadCursorW(nullptr, IDC_HAND);
        case FEATHER_CURSOR_TEXT:
            return LoadCursorW(nullptr, IDC_IBEAM);
        default:
            return LoadCursorW(nullptr, IDC_ARROW);
    }
}

}  // namespace

extern "C" FeatherSurfaceHost* feather_surface_create(
    void* parent_hwnd,
    int32_t x,
    int32_t y,
    int32_t width,
    int32_t height,
    int visible,
    FeatherSurfaceCallback callback,
    void* user_data) {
    if (!parent_hwnd || !ensure_surface_class()) return nullptr;

    auto* host = new (std::nothrow) FeatherSurfaceHost();
    if (!host) return nullptr;
    host->cursor = LoadCursorW(nullptr, IDC_ARROW);
    host->callback = callback;
    host->user_data = user_data;

    const DWORD style = WS_CHILD | WS_CLIPCHILDREN | (visible ? WS_VISIBLE : 0);
    const int safe_w = width > 0 ? width : 1;
    const int safe_h = height > 0 ? height : 1;
    HWND hwnd = CreateWindowExW(
        0,
        kSurfaceClassName,
        L"",
        style,
        x,
        y,
        safe_w,
        safe_h,
        reinterpret_cast<HWND>(parent_hwnd),
        nullptr,
        GetModuleHandleW(nullptr),
        nullptr);
    if (!hwnd) {
        delete host;
        return nullptr;
    }

    host->hwnd = hwnd;
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(host));
    return host;
}

extern "C" void feather_surface_destroy(FeatherSurfaceHost* host) {
    if (!host) return;
    if (host->hwnd) {
        SetWindowLongPtrW(host->hwnd, GWLP_USERDATA, 0);
        DestroyWindow(host->hwnd);
        host->hwnd = nullptr;
    }
    delete[] host->bgra;
    host->bgra = nullptr;
    host->bgra_cap = 0;
    host->bgra_len = 0;
    delete host;
}

extern "C" void feather_surface_set_bounds(
    FeatherSurfaceHost* host,
    int32_t x,
    int32_t y,
    int32_t width,
    int32_t height) {
    if (!host || !host->hwnd) return;
    const int safe_w = width > 0 ? width : 1;
    const int safe_h = height > 0 ? height : 1;
    SetWindowPos(
        host->hwnd,
        HWND_TOP,
        x,
        y,
        safe_w,
        safe_h,
        SWP_NOACTIVATE);
}

extern "C" void feather_surface_set_visible(FeatherSurfaceHost* host, int visible) {
    if (!host || !host->hwnd) return;
    ShowWindow(host->hwnd, visible ? SW_SHOWNOACTIVATE : SW_HIDE);
}

extern "C" void feather_surface_focus(FeatherSurfaceHost* host) {
    if (!host || !host->hwnd) return;
    SetFocus(host->hwnd);
}

extern "C" void feather_surface_set_cursor(FeatherSurfaceHost* host, int cursor) {
    if (!host || !host->hwnd) return;
    HCURSOR next = cursor_handle_for(cursor);
    if (!next || next == host->cursor) return;
    host->cursor = next;
    POINT pt{};
    if (GetCursorPos(&pt) && ScreenToClient(host->hwnd, &pt)) {
        RECT client{};
        GetClientRect(host->hwnd, &client);
        if (PtInRect(&client, pt)) SetCursor(next);
    }
}

extern "C" int feather_surface_upload_rgba(
    FeatherSurfaceHost* host,
    uint32_t width,
    uint32_t height,
    const uint8_t* rgba,
    size_t rgba_len) {
    if (!host || !host->hwnd || !rgba) return 0;
    if (width == 0 || height == 0 || width > kMaxSurfaceDimension || height > kMaxSurfaceDimension) {
        return 0;
    }
    const size_t expected = static_cast<size_t>(width) * static_cast<size_t>(height) * 4u;
    if (rgba_len != expected) return 0;

    if (expected > host->bgra_cap) {
        auto* next = new (std::nothrow) uint8_t[expected];
        if (!next) return 0;
        delete[] host->bgra;
        host->bgra = next;
        host->bgra_cap = expected;
    }

    uint8_t* dst = host->bgra;
    for (size_t i = 0; i < expected; i += 4) {
        dst[i + 0] = rgba[i + 2];
        dst[i + 1] = rgba[i + 1];
        dst[i + 2] = rgba[i + 0];
        dst[i + 3] = rgba[i + 3];
    }
    host->bgra_len = expected;
    host->frame_w = width;
    host->frame_h = height;
    InvalidateRect(host->hwnd, nullptr, FALSE);
    return 1;
}

extern "C" void feather_surface_clear(FeatherSurfaceHost* host) {
    if (!host || !host->hwnd) return;
    host->bgra_len = 0;
    host->frame_w = 0;
    host->frame_h = 0;
    InvalidateRect(host->hwnd, nullptr, FALSE);
}
