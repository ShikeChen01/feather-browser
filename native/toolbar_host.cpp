// Pure-Win32 native toolbar, Start Page, and Settings panel for Feather Lite
// (`--engine feather --native-ui`, zero WebView2 processes).
//
// Double-buffered GDI rendering with a real native Win32 EDIT control inside
// the rounded address bar pill for crisp ClearType typography, full clipboard /
// IME / selection behavior, Per-Monitor DPI scaling, and <2 MiB RAM overhead.

#include "toolbar_host.h"

#define UNICODE
#define _UNICODE
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <windowsx.h>

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <new>
#include <string>
#include <vector>

namespace {

constexpr wchar_t kToolbarClassName[] = L"FeatherNativeToolbarHost";
constexpr int kEditControlId = 4101;
constexpr int kSearchEditControlId = 4102;
constexpr int kFindEditControlId = 4103;
constexpr int kChromeHeightDip = 80;
constexpr int kStripHeightDip = 38;
constexpr int kBarHeightDip = 42;

// Color palette matching Feather's light theme (`ui/index.html`)
constexpr COLORREF kColBg = RGB(0xE4, 0xE8, 0xEC);
constexpr COLORREF kColBar = RGB(0xFA, 0xFB, 0xFC);
constexpr COLORREF kColText = RGB(0x1B, 0x1F, 0x24);
constexpr COLORREF kColMuted = RGB(0x62, 0x6B, 0x77);
constexpr COLORREF kColField = RGB(0xE9, 0xED, 0xF1);
constexpr COLORREF kColHover = RGB(0xD8, 0xDF, 0xE7);
constexpr COLORREF kColBorder = RGB(0xD0, 0xD6, 0xDD);
constexpr COLORREF kColAccent = RGB(0x0F, 0x76, 0x6E);
constexpr COLORREF kColAccentSoft = RGB(0xDD, 0xF2, 0xF0);
constexpr COLORREF kColAccentText = RGB(0x0F, 0x76, 0x6E);
constexpr COLORREF kColFullAccent = RGB(0x02, 0x84, 0xC7);
constexpr COLORREF kColFullSoft = RGB(0xE0, 0xF2, 0xFE);
constexpr COLORREF kColFullText = RGB(0x03, 0x69, 0xA1);
constexpr COLORREF kColGold = RGB(0xD9, 0x77, 0x06);
constexpr COLORREF kColGoldSoft = RGB(0xFE, 0xF3, 0xC7);
constexpr COLORREF kColCardBg = RGB(0xFF, 0xFF, 0xFF);
constexpr COLORREF kColDisabled = RGB(0xB4, 0xBC, 0xC6);

struct TabItem {
    uint32_t id = 0;
    std::wstring title;
    int32_t state = FEATHER_TAB_ACTIVE;
    bool loading = false;
    bool audible = false;
};

struct BookmarkItem {
    std::wstring title;
    std::string url;
};

enum class HitKind {
    None,
    Tab,
    TabClose,
    NewTab,
    Back,
    Forward,
    ReloadStop,
    AddressWrap,
    BookmarkStar,
    FindWrap,
    FindPrev,
    FindNext,
    FindClose,
    ZoomPill,
    StatusPill,
    Shield,
    EnginePill,
    MemoryPill,
    SettingsBtn,
    QuickLink,
    BookmarkLink,
    SettingSearchPreset,
    SettingSearchWrap,
    SettingApplySearch,
    SettingToggleBlocker,
    SettingToggleRestore,
    SettingMemoryPreset,
    SettingReset,
    SettingClose,
};

struct HitZone {
    RECT rc{};
    HitKind kind = HitKind::None;
    uint32_t id = 0;
    std::string payload;
};

struct QuickLink {
    const wchar_t* label;
    const char* url;
};

constexpr QuickLink kQuickLinks[] = {
    {L"DuckDuckGo", "https://html.duckduckgo.com/html/?q=feather+browser"},
    {L"Wikipedia", "https://en.wikipedia.org/wiki/Rust_(programming_language)"},
    {L"GitHub", "https://github.com/rust-lang/rust"},
    {L"Hacker News", "https://news.ycombinator.com/"},
    {L"Rust", "https://www.rust-lang.org/"},
    {L"Python", "https://www.python.org/"},
};

struct SearchPreset {
    const wchar_t* label;
    const char* template_url;
};

constexpr SearchPreset kSearchPresets[] = {
    {L"DuckDuckGo (Default)", "https://html.duckduckgo.com/html/?q={}"},
    {L"Bing", "https://www.bing.com/search?q={}"},
    {L"Google", "https://www.google.com/search?q={}"},
    {L"Brave", "https://search.brave.com/search?q={}"},
    {L"Startpage", "https://www.startpage.com/sp/search?q={}"},
};

struct MemoryPreset {
    const wchar_t* label;
    uint64_t suspend_secs;
    uint64_t discard_secs;
    uint64_t budget_mb;
};

constexpr MemoryPreset kMemoryPresets[] = {
    {L"Balanced (30s / 10m / 1200 MB)", 30, 600, 1200},
    {L"Aggressive (10s / 2m / 600 MB)", 10, 120, 600},
    {L"Relaxed (120s / 30m / 2400 MB)", 120, 1800, 2400},
};

std::wstring utf8_to_wide(const uint8_t* data, size_t len) {
    if (!data || len == 0) return {};
    const int needed = MultiByteToWideChar(
        CP_UTF8, 0, reinterpret_cast<const char*>(data), static_cast<int>(len), nullptr, 0);
    if (needed <= 0) return {};
    std::wstring out(static_cast<size_t>(needed), L'\0');
    MultiByteToWideChar(
        CP_UTF8, 0, reinterpret_cast<const char*>(data), static_cast<int>(len), out.data(), needed);
    return out;
}

std::string wide_to_utf8(const std::wstring& w) {
    if (w.empty()) return {};
    const int needed = WideCharToMultiByte(
        CP_UTF8, 0, w.data(), static_cast<int>(w.size()), nullptr, 0, nullptr, nullptr);
    if (needed <= 0) return {};
    std::string out(static_cast<size_t>(needed), '\0');
    WideCharToMultiByte(
        CP_UTF8, 0, w.data(), static_cast<int>(w.size()), out.data(), needed, nullptr, nullptr);
    return out;
}

std::string json_escape(const std::string& raw) {
    std::string out;
    out.reserve(raw.size() + 8);
    for (unsigned char ch : raw) {
        switch (ch) {
            case '"': out += "\\\""; break;
            case '\\': out += "\\\\"; break;
            case '\b': out += "\\b"; break;
            case '\f': out += "\\f"; break;
            case '\n': out += "\\n"; break;
            case '\r': out += "\\r"; break;
            case '\t': out += "\\t"; break;
            default:
                if (ch < 0x20) {
                    char buf[8];
                    std::snprintf(buf, sizeof(buf), "\\u%04x", static_cast<unsigned int>(ch));
                    out += buf;
                } else {
                    out.push_back(static_cast<char>(ch));
                }
                break;
        }
    }
    return out;
}

int scale_dip(int dip, UINT dpi) {
    return MulDiv(dip, static_cast<int>(dpi), 96);
}

void draw_round_rect(HDC hdc, const RECT& rc, int radius, COLORREF fill, COLORREF border, int border_w = 1) {
    HBRUSH brush = CreateSolidBrush(fill);
    HPEN pen = (border_w > 0)
        ? CreatePen(PS_SOLID, border_w, border)
        : reinterpret_cast<HPEN>(GetStockObject(NULL_PEN));
    HGDIOBJ old_b = SelectObject(hdc, brush);
    HGDIOBJ old_p = SelectObject(hdc, pen);
    RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, radius * 2, radius * 2);
    SelectObject(hdc, old_b);
    SelectObject(hdc, old_p);
    DeleteObject(brush);
    if (border_w > 0) DeleteObject(pen);
}

void fill_rect_solid(HDC hdc, const RECT& rc, COLORREF color) {
    HBRUSH b = CreateSolidBrush(color);
    FillRect(hdc, &rc, b);
    DeleteObject(b);
}

HFONT make_ui_font(int pt_px, bool bold) {
    LOGFONTW lf{};
    lf.lfHeight = -pt_px;
    lf.lfWeight = bold ? FW_SEMIBOLD : FW_NORMAL;
    lf.lfQuality = CLEARTYPE_QUALITY;
    wcsncpy_s(lf.lfFaceName, LF_FACESIZE, L"Segoe UI", _TRUNCATE);
    return CreateFontIndirectW(&lf);
}

}  // namespace

struct FeatherToolbarHost {
    HWND hwnd = nullptr;
    HWND edit_hwnd = nullptr;
    HWND search_edit_hwnd = nullptr;
    HWND find_edit_hwnd = nullptr;
    WNDPROC orig_edit_proc = nullptr;
    WNDPROC orig_search_edit_proc = nullptr;
    WNDPROC orig_find_edit_proc = nullptr;
    FeatherToolbarUiCallback callback = nullptr;
    void* user_data = nullptr;

    UINT dpi = 96;
    HFONT font_ui = nullptr;
    HFONT font_ui_bold = nullptr;
    HFONT font_small = nullptr;
    HFONT font_title = nullptr;
    HFONT font_stat = nullptr;
    HBRUSH brush_field = nullptr;
    HBRUSH brush_bar = nullptr;

    bool edit_focused = false;
    bool search_edit_focused = false;
    bool find_edit_focused = false;
    bool suppress_autocomplete = false;
    bool in_programmatic_edit = false;
    bool tracking_mouse = false;
    int hover_index = -1;

    // Last pushed browser state
    std::vector<TabItem> tabs;
    std::vector<BookmarkItem> bookmarks;
    std::vector<std::wstring> suggestions;
    uint32_t active_tab_id = 0;
    std::wstring current_url;
    std::wstring status_msg;
    std::string search_url = "https://html.duckduckgo.com/html/?q={}";
    bool blank = true;
    bool settings_open = false;
    bool find_open = false;
    bool is_bookmarked = false;
    bool can_back = false;
    bool can_forward = false;
    bool loading = false;
    bool blocker_enabled = true;
    bool restore_session = true;
    bool is_webview2 = false;
    uint32_t find_current = 0;
    uint32_t find_total = 0;
    uint32_t zoom_pct = 100;
    uint32_t blocked_tab = 0;
    uint64_t blocked_total = 0;
    double memory_mb = 0.0;
    double commit_mb = 0.0;
    uint32_t process_count = 1;
    uint64_t suspend_secs = 30;
    uint64_t discard_secs = 600;
    uint64_t budget_mb = 1200;

    RECT addr_pill_rc{};
    RECT find_pill_rc{};
    RECT settings_search_rc{};
    std::vector<HitZone> zones;

    void emit_json(const std::string& json) const {
        if (!callback || json.empty()) return;
        callback(user_data, reinterpret_cast<const uint8_t*>(json.data()), json.size());
    }

    void recreate_fonts() {
        auto del = [](HFONT& f) {
            if (f) {
                DeleteObject(f);
                f = nullptr;
            }
        };
        del(font_ui);
        del(font_ui_bold);
        del(font_small);
        del(font_title);
        del(font_stat);
        font_ui = make_ui_font(scale_dip(14, dpi), false);
        font_ui_bold = make_ui_font(scale_dip(14, dpi), true);
        font_small = make_ui_font(scale_dip(12, dpi), false);
        font_title = make_ui_font(scale_dip(32, dpi), true);
        font_stat = make_ui_font(scale_dip(22, dpi), true);
        if (edit_hwnd && font_ui) {
            SendMessageW(edit_hwnd, WM_SETFONT, reinterpret_cast<WPARAM>(font_ui), TRUE);
        }
        if (search_edit_hwnd && font_ui) {
            SendMessageW(search_edit_hwnd, WM_SETFONT, reinterpret_cast<WPARAM>(font_ui), TRUE);
        }
        if (find_edit_hwnd && font_small) {
            SendMessageW(find_edit_hwnd, WM_SETFONT, reinterpret_cast<WPARAM>(font_small), TRUE);
        }
    }

    int s(int dip) const {
        return scale_dip(dip, dpi);
    }

    void sync_edit_text(bool force = false) {
        if (!edit_hwnd) return;
        if (edit_focused && !force) return;
        const int cur_len = GetWindowTextLengthW(edit_hwnd);
        std::wstring existing(static_cast<size_t>(std::max(0, cur_len)), L'\0');
        if (cur_len > 0) {
            GetWindowTextW(edit_hwnd, existing.data(), cur_len + 1);
        }
        if (existing != current_url) {
            in_programmatic_edit = true;
            SetWindowTextW(edit_hwnd, current_url.c_str());
            in_programmatic_edit = false;
        }
    }

    void sync_search_edit_text(bool force = false) {
        if (!search_edit_hwnd) return;
        if (search_edit_focused && !force) return;
        const std::wstring target = utf8_to_wide(
            reinterpret_cast<const uint8_t*>(search_url.data()), search_url.size());
        const int cur_len = GetWindowTextLengthW(search_edit_hwnd);
        std::wstring existing(static_cast<size_t>(std::max(0, cur_len)), L'\0');
        if (cur_len > 0) {
            GetWindowTextW(search_edit_hwnd, existing.data(), cur_len + 1);
        }
        if (existing != target) {
            SetWindowTextW(search_edit_hwnd, target.c_str());
        }
    }

    static std::wstring to_lower_ascii(const std::wstring& src) {
        std::wstring out;
        out.reserve(src.size());
        for (wchar_t ch : src) {
            if (ch >= L'A' && ch <= L'Z') out.push_back(static_cast<wchar_t>(ch - L'A' + L'a'));
            else out.push_back(ch);
        }
        return out;
    }

    void try_inline_autocomplete() {
        if (!edit_hwnd || !edit_focused || suppress_autocomplete || in_programmatic_edit) return;
        if (suggestions.empty()) return;

        DWORD sel_start = 0, sel_end = 0;
        SendMessageW(edit_hwnd, EM_GETSEL, reinterpret_cast<WPARAM>(&sel_start), reinterpret_cast<LPARAM>(&sel_end));
        const int len = GetWindowTextLengthW(edit_hwnd);
        if (len < 2 || sel_start != static_cast<DWORD>(len) || sel_end != static_cast<DWORD>(len)) return;

        std::wstring typed(static_cast<size_t>(len), L'\0');
        GetWindowTextW(edit_hwnd, typed.data(), len + 1);
        if (typed.find(L' ') != std::wstring::npos) return;

        const std::wstring needle = to_lower_ascii(typed);
        std::wstring completed;
        for (const auto& cand : suggestions) {
            const std::wstring low = to_lower_ascii(cand);
            if (low.size() > needle.size() && low.compare(0, needle.size(), needle) == 0) {
                completed = typed + cand.substr(needle.size());
                break;
            }
            // Also match host/path after stripping https://, http://, and optional www.
            size_t off = 0;
            if (low.compare(0, 8, L"https://") == 0) off = 8;
            else if (low.compare(0, 7, L"http://") == 0) off = 7;
            if (off > 0) {
                if (low.size() > off + needle.size() && low.compare(off, needle.size(), needle) == 0) {
                    completed = typed + cand.substr(off + needle.size());
                    break;
                }
                if (low.compare(off, 4, L"www.") == 0) {
                    const size_t off2 = off + 4;
                    if (low.size() > off2 + needle.size() && low.compare(off2, needle.size(), needle) == 0) {
                        completed = typed + cand.substr(off2 + needle.size());
                        break;
                    }
                }
            }
        }
        if (completed.size() > typed.size()) {
            in_programmatic_edit = true;
            SetWindowTextW(edit_hwnd, completed.c_str());
            SendMessageW(
                edit_hwnd, EM_SETSEL,
                static_cast<WPARAM>(typed.size()),
                static_cast<LPARAM>(completed.size()));
            in_programmatic_edit = false;
        }
    }

    void compute_layout(int w, int h) {
        zones.clear();
        if (w <= 0 || h <= 0) return;

        const int strip_h = s(kStripHeightDip);
        const int bar_h = s(kBarHeightDip);
        const int pad = s(8);

        // ---- 1. Tab strip (y = 0 .. strip_h) ----
        const int new_btn_w = s(30);
        const int tab_count = static_cast<int>(tabs.size());
        const int avail_tabs_w = std::max(s(80), w - pad * 2 - new_btn_w - s(6));
        const int max_tab_w = s(215);
        const int min_tab_w = s(56);
        const int gap = s(3);
        int tab_w = max_tab_w;
        if (tab_count > 0) {
            const int per = (avail_tabs_w - gap * std::max(0, tab_count - 1)) / tab_count;
            tab_w = std::clamp(per, min_tab_w, max_tab_w);
        }

        int tx = pad;
        for (const auto& tab : tabs) {
            RECT trc{tx, s(5), tx + tab_w, strip_h};
            zones.push_back({trc, HitKind::Tab, tab.id, {}});
            if (tab_w >= s(72)) {
                const int cw = s(20);
                RECT crc{trc.right - cw - s(5), trc.top + s(6), trc.right - s(5), trc.bottom - s(6)};
                zones.push_back({crc, HitKind::TabClose, tab.id, {}});
            }
            tx += tab_w + gap;
        }
        RECT new_rc{tx + s(2), s(6), tx + s(2) + new_btn_w, strip_h - s(2)};
        zones.push_back({new_rc, HitKind::NewTab, 0, {}});

        // ---- 2. Navigation bar (y = strip_h .. strip_h + bar_h) ----
        const int by0 = strip_h + s(6);
        const int by1 = strip_h + bar_h - s(6);
        const int btn_w = s(30);
        int lx = pad;

        zones.push_back({{lx, by0, lx + btn_w, by1}, HitKind::Back, 0, {}});
        lx += btn_w + s(2);
        zones.push_back({{lx, by0, lx + btn_w, by1}, HitKind::Forward, 0, {}});
        lx += btn_w + s(2);
        zones.push_back({{lx, by0, lx + btn_w, by1}, HitKind::ReloadStop, 0, {}});
        lx += btn_w + s(8);

        // Right-side pills (right-to-left)
        int rx = w - pad;
        const int gear_w = s(30);
        zones.push_back({{rx - gear_w, by0, rx, by1}, HitKind::SettingsBtn, 0, {}});
        rx -= gear_w + s(6);

        const int mem_w = s(74);
        zones.push_back({{rx - mem_w, by0 + s(2), rx, by1 - s(2)}, HitKind::MemoryPill, 0, {}});
        rx -= mem_w + s(6);

        const int eng_w = s(is_webview2 ? 84 : 70);
        zones.push_back({{rx - eng_w, by0 + s(2), rx, by1 - s(2)}, HitKind::EnginePill, 0, {}});
        rx -= eng_w + s(6);

        const int shield_w = (blocked_tab > 0) ? s(78) : s(56);
        zones.push_back({{rx - shield_w, by0 + s(2), rx, by1 - s(2)}, HitKind::Shield, 0, {}});
        rx -= shield_w + s(6);

        if (zoom_pct != 100 && zoom_pct > 0) {
            const int zw = s(50);
            zones.push_back({{rx - zw, by0 + s(2), rx, by1 - s(2)}, HitKind::ZoomPill, 0, {}});
            rx -= zw + s(6);
        }

        if (!status_msg.empty() && rx - lx > s(340)) {
            const int sw = std::min(s(170), std::max(s(90), static_cast<int>(status_msg.size()) * s(7) + s(18)));
            zones.push_back({{rx - sw, by0 + s(2), rx, by1 - s(2)}, HitKind::StatusPill, 0, {}});
            rx -= sw + s(6);
        }

        find_pill_rc = {};
        if (find_open && rx - lx > s(260)) {
            const int fw = std::min(s(240), (rx - lx) / 2);
            find_pill_rc = {rx - fw, by0, rx, by1};
            zones.push_back({find_pill_rc, HitKind::FindWrap, 0, {}});
            const int fbw = s(22);
            zones.push_back({{find_pill_rc.right - fbw - s(4), by0 + s(3), find_pill_rc.right - s(4), by1 - s(3)}, HitKind::FindClose, 0, {}});
            zones.push_back({{find_pill_rc.right - fbw * 2 - s(6), by0 + s(3), find_pill_rc.right - fbw - s(6), by1 - s(3)}, HitKind::FindNext, 0, {}});
            zones.push_back({{find_pill_rc.right - fbw * 3 - s(8), by0 + s(3), find_pill_rc.right - fbw * 2 - s(8), by1 - s(3)}, HitKind::FindPrev, 0, {}});
            if (find_edit_hwnd) {
                const int fh = s(17);
                const int fy = find_pill_rc.top + (find_pill_rc.bottom - find_pill_rc.top - fh) / 2;
                const int fx = find_pill_rc.left + s(8);
                const int few = std::max<int>(s(36), static_cast<int>(find_pill_rc.right - find_pill_rc.left) - fbw * 3 - s(56));
                SetWindowPos(find_edit_hwnd, HWND_TOP, fx, fy, few, fh, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            }
            rx -= fw + s(6);
        } else if (find_edit_hwnd) {
            ShowWindow(find_edit_hwnd, SW_HIDE);
        }

        rx -= s(4);
        const int addr_right = std::max(lx + s(90), rx);
        addr_pill_rc = {lx, by0, addr_right, by1};
        zones.push_back({addr_pill_rc, HitKind::AddressWrap, 0, {}});

        // Bookmark star button right inside the trailing edge of the address pill
        const int star_w = s(26);
        const RECT star_rc{addr_pill_rc.right - star_w - s(4), by0 + s(3), addr_pill_rc.right - s(4), by1 - s(3)};
        zones.push_back({star_rc, HitKind::BookmarkStar, 0, {}});

        // Position real Win32 EDIT control neatly inside addr_pill_rc (left of star)
        if (edit_hwnd) {
            const int edit_h = s(18);
            const int ey = addr_pill_rc.top + (addr_pill_rc.bottom - addr_pill_rc.top - edit_h) / 2;
            const int ex = addr_pill_rc.left + s(12);
            const int ew = std::max<int>(s(40), static_cast<int>(star_rc.left - addr_pill_rc.left) - s(16));
            SetWindowPos(edit_hwnd, HWND_TOP, ex, ey, ew, edit_h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }

        // ---- 3. Full-client content below chrome (Start Page or Settings) ----
        const int chrome_h = strip_h + bar_h;
        settings_search_rc = {};
        if (h <= chrome_h + s(20)) {
            if (search_edit_hwnd) ShowWindow(search_edit_hwnd, SW_HIDE);
            return;
        }

        if (settings_open) {
            const int card_w = std::min(s(660), w - s(48));
            const int cx0 = (w - card_w) / 2;
            int y = chrome_h + s(32);

            // Section 1: Search Engine presets
            y += s(66);
            int px = cx0 + s(24);
            for (const auto& sp : kSearchPresets) {
                const int pw = s(112) + (std::wcslen(sp.label) > 10 ? s(46) : 0);
                if (px + pw > cx0 + card_w - s(20)) {
                    px = cx0 + s(24);
                    y += s(38);
                }
                zones.push_back({{px, y, px + pw, y + s(30)}, HitKind::SettingSearchPreset, 0, sp.template_url});
                px += pw + s(8);
            }
            y += s(40);

            // Custom search URL input + Apply button
            const int apply_w = s(82);
            settings_search_rc = {cx0 + s(24), y, cx0 + card_w - s(32) - apply_w, y + s(32)};
            zones.push_back({settings_search_rc, HitKind::SettingSearchWrap, 0, {}});
            zones.push_back({{settings_search_rc.right + s(8), y, cx0 + card_w - s(24), y + s(32)}, HitKind::SettingApplySearch, 0, {}});
            if (search_edit_hwnd) {
                const int sh = s(18);
                const int sy = settings_search_rc.top + (settings_search_rc.bottom - settings_search_rc.top - sh) / 2;
                const int sx = settings_search_rc.left + s(10);
                const int sw = std::max<int>(s(60), static_cast<int>(settings_search_rc.right - settings_search_rc.left) - s(20));
                SetWindowPos(search_edit_hwnd, HWND_TOP, sx, sy, sw, sh, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            }
            y += s(46);

            // Section 2: Privacy & Session toggles
            const int tog_w = (card_w - s(56)) / 2;
            zones.push_back({{cx0 + s(24), y, cx0 + s(24) + tog_w, y + s(34)}, HitKind::SettingToggleBlocker, 0, {}});
            zones.push_back(
                {{cx0 + s(32) + tog_w, y, cx0 + s(32) + tog_w * 2, y + s(34)}, HitKind::SettingToggleRestore, 0, {}});
            y += s(52);

            // Section 3: Memory presets
            y += s(18);
            for (uint32_t i = 0; i < static_cast<uint32_t>(sizeof(kMemoryPresets) / sizeof(kMemoryPresets[0])); ++i) {
                zones.push_back({{cx0 + s(24), y, cx0 + card_w - s(24), y + s(32)}, HitKind::SettingMemoryPreset, i, {}});
                y += s(38);
            }
            y += s(12);

            // Bottom buttons: Reset & Close
            zones.push_back({{cx0 + s(24), y, cx0 + s(180), y + s(34)}, HitKind::SettingReset, 0, {}});
            zones.push_back({{cx0 + card_w - s(164), y, cx0 + card_w - s(24), y + s(34)}, HitKind::SettingClose, 0, {}});
        } else {
            if (search_edit_hwnd) ShowWindow(search_edit_hwnd, SW_HIDE);
            if (blank) {
                const int center_x = w / 2;
                const int base_y = chrome_h + std::max(s(40), (h - chrome_h) / 6);
                const int pill_w = s(108);
                const int pill_h = s(32);
                const int pill_gap = s(10);
                const int count = static_cast<int>(sizeof(kQuickLinks) / sizeof(kQuickLinks[0]));
                const int row_w = count * pill_w + (count - 1) * pill_gap;
                int qx = std::max(s(16), center_x - row_w / 2);
                const int qy = base_y + s(96);
                for (int i = 0; i < count; ++i) {
                    if (qx + pill_w > w - s(16)) break;
                    zones.push_back({{qx, qy, qx + pill_w, qy + pill_h}, HitKind::QuickLink, static_cast<uint32_t>(i), kQuickLinks[i].url});
                    qx += pill_w + pill_gap;
                }

                // Saved bookmarks row (up to 6 visible pills directly below quick links)
                if (!bookmarks.empty()) {
                    const int bcount = std::min<int>(6, static_cast<int>(bookmarks.size()));
                    const int bw = s(124);
                    const int bgap = s(8);
                    const int brow_w = bcount * bw + (bcount - 1) * bgap;
                    int bx = std::max(s(16), center_x - brow_w / 2);
                    const int by = qy + pill_h + s(14);
                    for (int i = 0; i < bcount; ++i) {
                        if (bx + bw > w - s(16)) break;
                        zones.push_back({{bx, by, bx + bw, by + s(28)}, HitKind::BookmarkLink, static_cast<uint32_t>(i), bookmarks[static_cast<size_t>(i)].url});
                        bx += bw + bgap;
                    }
                }
            }
        }
    }

    int hit_test(int x, int y) const {
        POINT pt{x, y};
        for (int i = static_cast<int>(zones.size()) - 1; i >= 0; --i) {
            if (PtInRect(&zones[static_cast<size_t>(i)].rc, pt)) {
                return i;
            }
        }
        return -1;
    }

    void paint(HDC dst, int w, int h) {
        compute_layout(w, h);

        HDC mem = CreateCompatibleDC(dst);
        HBITMAP bmp = CreateCompatibleBitmap(dst, w, h);
        HGDIOBJ old_bmp = SelectObject(mem, bmp);
        SetBkMode(mem, TRANSPARENT);

        const int strip_h = s(kStripHeightDip);
        const int bar_h = s(kBarHeightDip);
        const int chrome_h = strip_h + bar_h;

        // Background fills
        fill_rect_solid(mem, {0, 0, w, strip_h}, kColBg);
        fill_rect_solid(mem, {0, strip_h, w, chrome_h}, kColBar);
        fill_rect_solid(mem, {0, chrome_h - 1, w, chrome_h}, kColBorder);
        if (h > chrome_h) {
            fill_rect_solid(mem, {0, chrome_h, w, h}, kColBg);
        }

        // ---- Draw Tab Strip ----
        for (int i = 0; i < static_cast<int>(zones.size()); ++i) {
            const auto& z = zones[static_cast<size_t>(i)];
            const bool hovered = (i == hover_index);

            if (z.kind == HitKind::Tab) {
                const auto it = std::find_if(tabs.begin(), tabs.end(), [&](const TabItem& t) { return t.id == z.id; });
                if (it == tabs.end()) continue;
                const bool active = (it->id == active_tab_id);
                if (active) {
                    draw_round_rect(mem, {z.rc.left, z.rc.top, z.rc.right, z.rc.bottom + s(6)}, s(8), kColBar, kColBar, 0);
                } else if (hovered) {
                    draw_round_rect(mem, z.rc, s(7), kColHover, kColHover, 0);
                }

                // Status dot on left of tab
                const COLORREF dot_col = it->loading ? kColAccent : (active ? kColAccent : kColMuted);
                const int dr = s(4);
                const int dcx = z.rc.left + s(14);
                const int dcy = (z.rc.top + z.rc.bottom) / 2;
                draw_round_rect(mem, {dcx - dr, dcy - dr, dcx + dr, dcy + dr}, dr, dot_col, dot_col, 0);

                // Badge (`zz` / `off`)
                std::wstring badge;
                if (it->state == FEATHER_TAB_SLEEPING) badge = L"zz";
                else if (it->state == FEATHER_TAB_UNLOADED) badge = L"off";

                int right_limit = z.rc.right - s(26);
                if (!badge.empty() && z.rc.right - z.rc.left > s(96)) {
                    SelectObject(mem, font_small);
                    SetTextColor(mem, kColMuted);
                    RECT brc{right_limit - s(24), z.rc.top, right_limit, z.rc.bottom};
                    DrawTextW(mem, badge.c_str(), -1, &brc, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
                    right_limit -= s(26);
                }

                SelectObject(mem, active ? font_ui_bold : font_ui);
                SetTextColor(mem, active ? kColText : kColMuted);
                RECT trc{z.rc.left + s(24), z.rc.top, std::max<int>(static_cast<int>(z.rc.left) + s(28), right_limit), z.rc.bottom};
                const wchar_t* title = it->title.empty() ? L"New tab" : it->title.c_str();
                DrawTextW(mem, title, -1, &trc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
            } else if (z.kind == HitKind::TabClose) {
                const bool active = (z.id == active_tab_id);
                if (hovered) {
                    draw_round_rect(mem, z.rc, s(5), kColHover, kColHover, 0);
                }
                if (active || hovered) {
                    SelectObject(mem, font_small);
                    SetTextColor(mem, hovered ? kColText : kColMuted);
                    RECT crc = z.rc;
                    DrawTextW(mem, L"\u00D7", -1, &crc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                }
            } else if (z.kind == HitKind::NewTab) {
                if (hovered) draw_round_rect(mem, z.rc, s(7), kColHover, kColHover, 0);
                SelectObject(mem, font_ui_bold);
                SetTextColor(mem, hovered ? kColText : kColMuted);
                RECT nrc = z.rc;
                DrawTextW(mem, L"+", -1, &nrc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            } else if (z.kind == HitKind::Back || z.kind == HitKind::Forward || z.kind == HitKind::ReloadStop) {
                const bool enabled = (z.kind == HitKind::Back) ? can_back : (z.kind == HitKind::Forward ? can_forward : true);
                if (hovered && enabled) draw_round_rect(mem, z.rc, s(7), kColHover, kColHover, 0);
                SelectObject(mem, font_ui_bold);
                SetTextColor(mem, enabled ? kColText : kColDisabled);
                const wchar_t* glyph = (z.kind == HitKind::Back)
                    ? L"\u2190"
                    : (z.kind == HitKind::Forward ? L"\u2192" : (loading ? L"\u2715" : L"\u21BB"));
                RECT grc = z.rc;
                DrawTextW(mem, glyph, -1, &grc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            } else if (z.kind == HitKind::AddressWrap) {
                const COLORREF fill = edit_focused ? kColCardBg : kColField;
                const COLORREF border = edit_focused ? kColAccent : kColBorder;
                draw_round_rect(mem, z.rc, s(14), fill, border, edit_focused ? 2 : 1);
            } else if (z.kind == HitKind::BookmarkStar) {
                if (hovered) draw_round_rect(mem, z.rc, s(8), kColHover, kColHover, 0);
                SelectObject(mem, font_ui_bold);
                SetTextColor(mem, is_bookmarked ? kColGold : kColMuted);
                RECT src = z.rc;
                DrawTextW(mem, is_bookmarked ? L"\u2605" : L"\u2606", -1, &src, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            } else if (z.kind == HitKind::FindWrap) {
                const COLORREF border = find_edit_focused ? kColAccent : kColBorder;
                draw_round_rect(mem, z.rc, s(12), kColCardBg, border, find_edit_focused ? 2 : 1);
                if (find_total > 0 || find_current > 0) {
                    SelectObject(mem, font_small);
                    SetTextColor(mem, kColMuted);
                    wchar_t fbuf[24]{};
                    std::swprintf(fbuf, 24, L"%u/%u", find_current, find_total);
                    RECT frc{z.rc.right - s(112), z.rc.top, z.rc.right - s(76), z.rc.bottom};
                    DrawTextW(mem, fbuf, -1, &frc, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
                }
            } else if (z.kind == HitKind::FindPrev || z.kind == HitKind::FindNext || z.kind == HitKind::FindClose) {
                if (hovered) draw_round_rect(mem, z.rc, s(6), kColHover, kColHover, 0);
                SelectObject(mem, font_small);
                SetTextColor(mem, hovered ? kColText : kColMuted);
                const wchar_t* fg = (z.kind == HitKind::FindPrev)
                    ? L"\u2191"
                    : (z.kind == HitKind::FindNext ? L"\u2193" : L"\u00D7");
                RECT frc = z.rc;
                DrawTextW(mem, fg, -1, &frc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            } else if (z.kind == HitKind::ZoomPill) {
                const COLORREF bg = hovered ? kColHover : kColField;
                draw_round_rect(mem, z.rc, s(11), bg, kColBorder, 1);
                SelectObject(mem, font_small);
                SetTextColor(mem, kColText);
                wchar_t zbuf[16]{};
                std::swprintf(zbuf, 16, L"%u%%", zoom_pct);
                RECT zrc = z.rc;
                DrawTextW(mem, zbuf, -1, &zrc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            } else if (z.kind == HitKind::StatusPill) {
                draw_round_rect(mem, z.rc, s(11), kColAccentSoft, kColAccent, 1);
                SelectObject(mem, font_small);
                SetTextColor(mem, kColAccentText);
                RECT src{z.rc.left + s(6), z.rc.top, z.rc.right - s(6), z.rc.bottom};
                DrawTextW(mem, status_msg.c_str(), -1, &src, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
            } else if (z.kind == HitKind::Shield) {
                const COLORREF bg = hovered ? kColHover : (blocker_enabled ? kColAccentSoft : kColField);
                draw_round_rect(mem, z.rc, s(12), bg, blocker_enabled ? kColAccent : kColBorder, 1);
                SelectObject(mem, font_small);
                SetTextColor(mem, blocker_enabled ? kColAccentText : kColMuted);
                wchar_t buf[32]{};
                if (blocked_tab > 0) {
                    std::swprintf(buf, 32, L"Ads %u", blocked_tab);
                } else {
                    std::swprintf(buf, 32, blocker_enabled ? L"Shield" : L"Off");
                }
                RECT src = z.rc;
                DrawTextW(mem, buf, -1, &src, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            } else if (z.kind == HitKind::EnginePill) {
                const COLORREF bg = is_webview2 ? kColFullSoft : kColAccentSoft;
                const COLORREF border = is_webview2 ? kColFullAccent : kColAccent;
                const COLORREF fg = is_webview2 ? kColFullText : kColAccentText;
                draw_round_rect(mem, z.rc, s(12), bg, border, 1);
                SelectObject(mem, font_small);
                SetTextColor(mem, fg);
                RECT erc = z.rc;
                DrawTextW(mem, is_webview2 ? L"Full Compat" : L"Rust Lite", -1, &erc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            } else if (z.kind == HitKind::MemoryPill) {
                const COLORREF bg = hovered ? kColHover : kColAccentSoft;
                draw_round_rect(mem, z.rc, s(12), bg, kColAccent, 1);
                SelectObject(mem, font_small);
                SetTextColor(mem, kColAccentText);
                wchar_t buf[32]{};
                std::swprintf(buf, 32, L"%.0f MB", std::max(0.0, memory_mb));
                RECT mrc = z.rc;
                DrawTextW(mem, buf, -1, &mrc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            } else if (z.kind == HitKind::SettingsBtn) {
                const COLORREF bg = settings_open ? kColAccentSoft : (hovered ? kColHover : kColBar);
                if (settings_open || hovered) draw_round_rect(mem, z.rc, s(7), bg, bg, 0);
                SelectObject(mem, font_ui_bold);
                SetTextColor(mem, settings_open ? kColAccentText : kColMuted);
                RECT grc = z.rc;
                DrawTextW(mem, L"\u2699", -1, &grc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            }
        }

        // ---- Draw Full-Client Content (Start Page or Settings Panel) ----
        if (h > chrome_h + s(20)) {
            if (settings_open) {
                paint_settings(mem, w, chrome_h);
            } else if (blank) {
                paint_start_page(mem, w, h, chrome_h);
            }
        }

        BitBlt(dst, 0, 0, w, h, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old_bmp);
        DeleteObject(bmp);
        DeleteDC(mem);
    }

    void paint_start_page(HDC mem, int w, int h, int chrome_h) const {
        const int cx = w / 2;
        const int base_y = chrome_h + std::max(s(40), (h - chrome_h) / 6);

        // Feather emblem + heading (teal for Lite, sky blue for Full)
        const int r = s(22);
        const COLORREF emblem_col = is_webview2 ? kColFullAccent : kColAccent;
        draw_round_rect(mem, {cx - s(128), base_y + s(2), cx - s(128) + r * 2, base_y + s(2) + r * 2}, r, emblem_col, emblem_col, 0);
        HPEN qpen = CreatePen(PS_SOLID, s(3), RGB(0xF0, 0xFD, 0xFA));
        HGDIOBJ old_p = SelectObject(mem, qpen);
        MoveToEx(mem, cx - s(128) + s(12), base_y + s(34), nullptr);
        LineTo(mem, cx - s(128) + s(32), base_y + s(14));
        SelectObject(mem, old_p);
        DeleteObject(qpen);

        SelectObject(mem, font_title);
        SetTextColor(mem, kColText);
        RECT hrc{cx - s(72), base_y, cx + s(240), base_y + s(46)};
        DrawTextW(mem, is_webview2 ? L"Feather Full" : L"Feather Lite", -1, &hrc, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

        SelectObject(mem, font_ui);
        SetTextColor(mem, kColMuted);
        RECT subrc{s(20), base_y + s(52), w - s(20), base_y + s(76)};
        DrawTextW(
            mem,
            is_webview2
                ? L"100% Chromium Web Compatibility  \u00B7  Tuned WebView2 + Native UI + Hibernate"
                : L"Pure-Rust Sandboxed Engine  \u00B7  Zero WebView2  \u00B7  Type a URL or search above (Ctrl+L)",
            -1,
            &subrc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE);

        // Quick-link pills & Saved Bookmark pills
        for (int i = 0; i < static_cast<int>(zones.size()); ++i) {
            const auto& z = zones[static_cast<size_t>(i)];
            const bool hovered = (i == hover_index);
            if (z.kind == HitKind::QuickLink) {
                draw_round_rect(
                    mem, z.rc, s(16),
                    hovered ? kColAccentSoft : kColCardBg,
                    hovered ? kColAccent : kColBorder, 1);
                SelectObject(mem, font_ui);
                SetTextColor(mem, hovered ? kColAccentText : kColText);
                RECT qrc = z.rc;
                DrawTextW(mem, kQuickLinks[z.id].label, -1, &qrc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            } else if (z.kind == HitKind::BookmarkLink && z.id < bookmarks.size()) {
                draw_round_rect(
                    mem, z.rc, s(14),
                    hovered ? kColGoldSoft : kColCardBg,
                    hovered ? kColGold : kColBorder, 1);
                SelectObject(mem, font_small);
                SetTextColor(mem, hovered ? kColGold : kColText);
                std::wstring lbl = L"\u2605 " + bookmarks[z.id].title;
                RECT brc{z.rc.left + s(8), z.rc.top, z.rc.right - s(8), z.rc.bottom};
                DrawTextW(mem, lbl.c_str(), -1, &brc, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
            }
        }

        // 4 Stat cards
        const int card_w = s(146);
        const int card_h = s(76);
        const int gap = s(12);
        const int total_w = 4 * card_w + 3 * gap;
        int sx = std::max(s(16), cx - total_w / 2);
        const int sy = base_y + (bookmarks.empty() ? s(156) : s(192));

        struct StatCard {
            std::wstring val;
            const wchar_t* label;
        };
        wchar_t b_ram[32]{}, b_cm[32]{}, b_pr[32]{}, b_bl[32]{};
        std::swprintf(b_ram, 32, L"%.1f MB", std::max(0.0, memory_mb));
        std::swprintf(b_cm, 32, L"%.1f MB", std::max(0.0, commit_mb));
        std::swprintf(b_pr, 32, L"%u", process_count);
        std::swprintf(b_bl, 32, L"%llu", static_cast<unsigned long long>(blocked_total));

        const StatCard cards[4] = {
            {b_ram, L"Private RAM"},
            {b_cm, L"Private Commit"},
            {b_pr, L"OS Processes"},
            {b_bl, L"Trackers Blocked"},
        };

        for (const auto& c : cards) {
            if (sx + card_w > w - s(16)) break;
            RECT crc{sx, sy, sx + card_w, sy + card_h};
            draw_round_rect(mem, crc, s(12), kColCardBg, kColBorder, 1);
            SelectObject(mem, font_stat);
            SetTextColor(mem, kColAccentText);
            RECT vrc{crc.left + s(14), crc.top + s(12), crc.right - s(12), crc.top + s(42)};
            DrawTextW(mem, c.val.c_str(), -1, &vrc, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            SelectObject(mem, font_small);
            SetTextColor(mem, kColMuted);
            RECT lrc{crc.left + s(14), crc.top + s(44), crc.right - s(12), crc.bottom - s(10)};
            DrawTextW(mem, c.label, -1, &lrc, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            sx += card_w + gap;
        }
    }

    void paint_settings(HDC mem, int w, int chrome_h) const {
        const int card_w = std::min(s(660), w - s(48));
        const int cx0 = (w - card_w) / 2;
        const int cy0 = chrome_h + s(24);
        const int card_h = s(492);
        draw_round_rect(mem, {cx0, cy0, cx0 + card_w, cy0 + card_h}, s(14), kColCardBg, kColBorder, 1);

        SelectObject(mem, font_stat);
        SetTextColor(mem, kColText);
        RECT trc{cx0 + s(24), cy0 + s(18), cx0 + card_w - s(24), cy0 + s(48)};
        DrawTextW(mem, is_webview2 ? L"Feather Full Settings" : L"Feather Lite Settings", -1, &trc, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

        SelectObject(mem, font_small);
        SetTextColor(mem, kColMuted);
        RECT subrc{cx0 + s(24), cy0 + s(48), cx0 + card_w - s(24), cy0 + s(68)};
        DrawTextW(mem, L"Changes save immediately to config.json", -1, &subrc, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

        SelectObject(mem, font_ui_bold);
        SetTextColor(mem, kColText);
        RECT s1{cx0 + s(24), cy0 + s(74), cx0 + card_w - s(24), cy0 + s(96)};
        DrawTextW(mem, L"Search Engine", -1, &s1, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

        // Draw all interactive setting buttons from `zones`
        for (int i = 0; i < static_cast<int>(zones.size()); ++i) {
            const auto& z = zones[static_cast<size_t>(i)];
            const bool hovered = (i == hover_index);
            switch (z.kind) {
                case HitKind::SettingSearchPreset: {
                    const bool active = (search_url == z.payload);
                    draw_round_rect(
                        mem, z.rc, s(8),
                        active ? kColAccentSoft : (hovered ? kColHover : kColBar),
                        active ? kColAccent : kColBorder, active ? 2 : 1);
                    SelectObject(mem, active ? font_ui_bold : font_small);
                    SetTextColor(mem, active ? kColAccentText : kColText);
                    const wchar_t* lbl = L"Search";
                    for (const auto& sp : kSearchPresets) {
                        if (z.payload == sp.template_url) { lbl = sp.label; break; }
                    }
                    RECT rc = z.rc;
                    DrawTextW(mem, lbl, -1, &rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                    break;
                }
                case HitKind::SettingSearchWrap: {
                    draw_round_rect(
                        mem, z.rc, s(8),
                        search_edit_focused ? kColCardBg : kColField,
                        search_edit_focused ? kColAccent : kColBorder,
                        search_edit_focused ? 2 : 1);
                    break;
                }
                case HitKind::SettingApplySearch: {
                    draw_round_rect(
                        mem, z.rc, s(8),
                        hovered ? kColAccent : kColAccentSoft,
                        kColAccent, 1);
                    SelectObject(mem, font_ui_bold);
                    SetTextColor(mem, hovered ? RGB(0xFF, 0xFF, 0xFF) : kColAccentText);
                    RECT rc = z.rc;
                    DrawTextW(mem, L"Apply", -1, &rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                    break;
                }
                case HitKind::SettingToggleBlocker: {
                    draw_round_rect(
                        mem, z.rc, s(8),
                        blocker_enabled ? kColAccentSoft : (hovered ? kColHover : kColBar),
                        blocker_enabled ? kColAccent : kColBorder, 1);
                    SelectObject(mem, font_ui);
                    SetTextColor(mem, blocker_enabled ? kColAccentText : kColText);
                    RECT rc = z.rc;
                    DrawTextW(mem, blocker_enabled ? L"Block Ads & Trackers: ON" : L"Block Ads & Trackers: OFF",
                              -1, &rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                    break;
                }
                case HitKind::SettingToggleRestore: {
                    draw_round_rect(
                        mem, z.rc, s(8),
                        restore_session ? kColAccentSoft : (hovered ? kColHover : kColBar),
                        restore_session ? kColAccent : kColBorder, 1);
                    SelectObject(mem, font_ui);
                    SetTextColor(mem, restore_session ? kColAccentText : kColText);
                    RECT rc = z.rc;
                    DrawTextW(mem, restore_session ? L"Restore Previous Tabs: ON" : L"Restore Previous Tabs: OFF",
                              -1, &rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                    break;
                }
                case HitKind::SettingMemoryPreset: {
                    const auto& mp = kMemoryPresets[z.id];
                    const bool active = (suspend_secs == mp.suspend_secs && discard_secs == mp.discard_secs);
                    draw_round_rect(
                        mem, z.rc, s(8),
                        active ? kColAccentSoft : (hovered ? kColHover : kColBar),
                        active ? kColAccent : kColBorder, active ? 2 : 1);
                    SelectObject(mem, active ? font_ui_bold : font_ui);
                    SetTextColor(mem, active ? kColAccentText : kColText);
                    RECT rc = z.rc;
                    DrawTextW(mem, mp.label, -1, &rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                    break;
                }
                case HitKind::SettingReset: {
                    draw_round_rect(mem, z.rc, s(8), hovered ? kColHover : kColBar, kColBorder, 1);
                    SelectObject(mem, font_ui);
                    SetTextColor(mem, kColMuted);
                    RECT rc = z.rc;
                    DrawTextW(mem, L"Reset to Defaults", -1, &rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                    break;
                }
                case HitKind::SettingClose: {
                    draw_round_rect(mem, z.rc, s(8), kColAccent, kColAccent, 1);
                    SelectObject(mem, font_ui_bold);
                    SetTextColor(mem, RGB(0xFF, 0xFF, 0xFF));
                    RECT rc = z.rc;
                    DrawTextW(mem, L"Done", -1, &rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                    break;
                }
                default:
                    break;
            }
        }
    }

    void handle_click(int x, int y, bool middle) {
        const int idx = hit_test(x, y);
        if (idx < 0) return;
        const auto& z = zones[static_cast<size_t>(idx)];

        if (middle) {
            if (z.kind == HitKind::Tab || z.kind == HitKind::TabClose) {
                emit_json("{\"cmd\":\"close_tab\",\"id\":" + std::to_string(z.id) + "}");
            }
            return;
        }

        switch (z.kind) {
            case HitKind::Tab:
                emit_json("{\"cmd\":\"activate\",\"id\":" + std::to_string(z.id) + "}");
                break;
            case HitKind::TabClose:
                emit_json("{\"cmd\":\"close_tab\",\"id\":" + std::to_string(z.id) + "}");
                break;
            case HitKind::NewTab:
                emit_json("{\"cmd\":\"new_tab\"}");
                break;
            case HitKind::Back:
                if (can_back) emit_json("{\"cmd\":\"back\"}");
                break;
            case HitKind::Forward:
                if (can_forward) emit_json("{\"cmd\":\"forward\"}");
                break;
            case HitKind::ReloadStop:
                emit_json(loading ? "{\"cmd\":\"stop\"}" : "{\"cmd\":\"reload\"}");
                break;
            case HitKind::AddressWrap:
                if (edit_hwnd) {
                    SetFocus(edit_hwnd);
                    SendMessageW(edit_hwnd, EM_SETSEL, 0, -1);
                }
                break;
            case HitKind::BookmarkStar:
                emit_json("{\"cmd\":\"toggle_bookmark\"}");
                break;
            case HitKind::FindWrap:
                if (find_edit_hwnd) {
                    SetFocus(find_edit_hwnd);
                    SendMessageW(find_edit_hwnd, EM_SETSEL, 0, -1);
                }
                break;
            case HitKind::FindPrev:
                emit_json("{\"cmd\":\"find_step\",\"forward\":false}");
                break;
            case HitKind::FindNext:
                emit_json("{\"cmd\":\"find_step\",\"forward\":true}");
                break;
            case HitKind::FindClose:
                emit_json("{\"cmd\":\"find_close\"}");
                break;
            case HitKind::ZoomPill:
                emit_json("{\"cmd\":\"key\",\"action\":\"zoom_reset\"}");
                break;
            case HitKind::StatusPill:
                emit_json("{\"cmd\":\"clear_status\"}");
                break;
            case HitKind::Shield:
                emit_json("{\"cmd\":\"toggle_blocker\"}");
                break;
            case HitKind::EnginePill:
            case HitKind::SettingsBtn:
                emit_json(settings_open ? "{\"cmd\":\"set_settings_open\",\"open\":false}"
                                        : "{\"cmd\":\"set_settings_open\",\"open\":true}");
                break;
            case HitKind::MemoryPill:
                emit_json("{\"cmd\":\"free_memory\"}");
                break;
            case HitKind::QuickLink:
            case HitKind::BookmarkLink:
                emit_json("{\"cmd\":\"navigate\",\"text\":\"" + json_escape(z.payload) + "\"}");
                break;
            case HitKind::SettingSearchPreset:
                emit_json("{\"cmd\":\"save_settings\",\"searchUrl\":\"" + json_escape(z.payload) + "\"}");
                break;
            case HitKind::SettingSearchWrap:
                if (search_edit_hwnd) {
                    SetFocus(search_edit_hwnd);
                    SendMessageW(search_edit_hwnd, EM_SETSEL, 0, -1);
                }
                break;
            case HitKind::SettingApplySearch:
                if (search_edit_hwnd) {
                    const int len = GetWindowTextLengthW(search_edit_hwnd);
                    std::wstring txt(static_cast<size_t>(std::max(0, len)), L'\0');
                    if (len > 0) GetWindowTextW(search_edit_hwnd, txt.data(), len + 1);
                    emit_json("{\"cmd\":\"save_settings\",\"searchUrl\":\"" + json_escape(wide_to_utf8(txt)) + "\"}");
                }
                break;
            case HitKind::SettingToggleBlocker:
                emit_json(std::string("{\"cmd\":\"save_settings\",\"blockTrackers\":") +
                          (blocker_enabled ? "false}" : "true}"));
                break;
            case HitKind::SettingToggleRestore:
                emit_json(std::string("{\"cmd\":\"save_settings\",\"restoreSession\":") +
                          (restore_session ? "false}" : "true}"));
                break;
            case HitKind::SettingMemoryPreset: {
                const auto& mp = kMemoryPresets[z.id];
                emit_json("{\"cmd\":\"save_settings\",\"suspendSecs\":" + std::to_string(mp.suspend_secs) +
                          ",\"discardSecs\":" + std::to_string(mp.discard_secs) +
                          ",\"budgetMb\":" + std::to_string(mp.budget_mb) + "}");
                break;
            }
            case HitKind::SettingReset:
                emit_json("{\"cmd\":\"reset_settings\"}");
                break;
            case HitKind::SettingClose:
                emit_json("{\"cmd\":\"set_settings_open\",\"open\":false}");
                break;
            case HitKind::None:
                break;
        }
    }
};

namespace {

bool dispatch_shortcut_if_matched(FeatherToolbarHost* host, WPARAM vk) {
    const bool ctrl = (GetKeyState(VK_CONTROL) & 0x8000) != 0;
    const bool shift = (GetKeyState(VK_SHIFT) & 0x8000) != 0;
    const bool alt = (GetKeyState(VK_MENU) & 0x8000) != 0;

    if (ctrl && !alt) {
        if (vk == 'T' && !shift) { host->emit_json("{\"cmd\":\"new_tab\"}"); return true; }
        if (vk == 'W' && !shift) { host->emit_json("{\"cmd\":\"key\",\"action\":\"close_tab\"}"); return true; }
        if (vk == 'T' && shift) { host->emit_json("{\"cmd\":\"key\",\"action\":\"reopen_tab\"}"); return true; }
        if (vk == 'L' && !shift) {
            if (host->edit_hwnd) {
                SetFocus(host->edit_hwnd);
                SendMessageW(host->edit_hwnd, EM_SETSEL, 0, -1);
            }
            return true;
        }
        if (vk == 'R' && !shift) { host->emit_json("{\"cmd\":\"reload\"}"); return true; }
        if (vk == 'D' && !shift) { host->emit_json("{\"cmd\":\"toggle_bookmark\"}"); return true; }
        if (vk == 'F' && !shift) { host->emit_json("{\"cmd\":\"key\",\"action\":\"find\"}"); return true; }
        if ((vk == VK_OEM_PLUS || vk == VK_ADD) && !shift) { host->emit_json("{\"cmd\":\"key\",\"action\":\"zoom_in\"}"); return true; }
        if ((vk == VK_OEM_MINUS || vk == VK_SUBTRACT) && !shift) { host->emit_json("{\"cmd\":\"key\",\"action\":\"zoom_out\"}"); return true; }
        if ((vk == '0' || vk == VK_NUMPAD0) && !shift) { host->emit_json("{\"cmd\":\"key\",\"action\":\"zoom_reset\"}"); return true; }
        if (vk == VK_TAB) {
            host->emit_json(shift ? "{\"cmd\":\"key\",\"action\":\"prev_tab\"}"
                                  : "{\"cmd\":\"key\",\"action\":\"next_tab\"}");
            return true;
        }
        if (vk >= '1' && vk <= '9' && !shift) {
            const int idx = (vk == '9') ? 99 : static_cast<int>(vk - '1');
            host->emit_json("{\"cmd\":\"key\",\"action\":\"select_tab\",\"index\":" + std::to_string(idx) + "}");
            return true;
        }
    }
    if (alt && !ctrl) {
        if (vk == VK_LEFT) { host->emit_json("{\"cmd\":\"back\"}"); return true; }
        if (vk == VK_RIGHT) { host->emit_json("{\"cmd\":\"forward\"}"); return true; }
        if (vk == 'D') {
            if (host->edit_hwnd) {
                SetFocus(host->edit_hwnd);
                SendMessageW(host->edit_hwnd, EM_SETSEL, 0, -1);
            }
            return true;
        }
    }
    if (!ctrl && !alt) {
        if (vk == VK_F5) { host->emit_json("{\"cmd\":\"reload\"}"); return true; }
        if (vk == VK_F11) { host->emit_json("{\"cmd\":\"key\",\"action\":\"fullscreen\"}"); return true; }
        if (vk == VK_F6) {
            if (host->edit_hwnd) {
                SetFocus(host->edit_hwnd);
                SendMessageW(host->edit_hwnd, EM_SETSEL, 0, -1);
            }
            return true;
        }
    }
    return false;
}

LRESULT CALLBACK edit_subclass_proc(HWND hwnd, UINT msg, WPARAM wparam, LPARAM lparam) {
    auto* host = reinterpret_cast<FeatherToolbarHost*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    if (!host || !host->orig_edit_proc) {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    switch (msg) {
        case WM_SETFOCUS:
            host->edit_focused = true;
            InvalidateRect(host->hwnd, nullptr, FALSE);
            break;
        case WM_KILLFOCUS:
            host->edit_focused = false;
            host->sync_edit_text(true);
            InvalidateRect(host->hwnd, nullptr, FALSE);
            break;
        case WM_KEYDOWN:
            if (wparam == VK_BACK || wparam == VK_DELETE) {
                host->suppress_autocomplete = true;
            } else {
                host->suppress_autocomplete = false;
            }
            if (wparam == VK_RETURN) {
                const int len = GetWindowTextLengthW(hwnd);
                std::wstring text(static_cast<size_t>(std::max(0, len)), L'\0');
                if (len > 0) GetWindowTextW(hwnd, text.data(), len + 1);
                host->edit_focused = false;
                host->emit_json("{\"cmd\":\"navigate\",\"text\":\"" + json_escape(wide_to_utf8(text)) + "\"}");
                host->emit_json("{\"cmd\":\"focus_page\"}");
                return 0;
            }
            if (wparam == VK_ESCAPE) {
                host->edit_focused = false;
                host->sync_edit_text(true);
                host->emit_json("{\"cmd\":\"focus_page\"}");
                return 0;
            }
            if ((GetKeyState(VK_CONTROL) & 0x8000) && wparam == 'A') {
                SendMessageW(hwnd, EM_SETSEL, 0, -1);
                return 0;
            }
            if (dispatch_shortcut_if_matched(host, wparam)) {
                return 0;
            }
            break;
        case WM_SYSKEYDOWN:
            if (dispatch_shortcut_if_matched(host, wparam)) {
                return 0;
            }
            break;
        case WM_CHAR:
            if (wparam == '\r' || wparam == '\n' || wparam == 0x1B) {
                return 0;  // Suppress beep on Enter / Escape
            }
            break;
        default:
            break;
    }
    return CallWindowProcW(host->orig_edit_proc, hwnd, msg, wparam, lparam);
}

LRESULT CALLBACK search_edit_subclass_proc(HWND hwnd, UINT msg, WPARAM wparam, LPARAM lparam) {
    auto* host = reinterpret_cast<FeatherToolbarHost*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    if (!host || !host->orig_search_edit_proc) {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    switch (msg) {
        case WM_SETFOCUS:
            host->search_edit_focused = true;
            InvalidateRect(host->hwnd, nullptr, FALSE);
            break;
        case WM_KILLFOCUS:
            host->search_edit_focused = false;
            InvalidateRect(host->hwnd, nullptr, FALSE);
            break;
        case WM_KEYDOWN:
            if (wparam == VK_RETURN) {
                const int len = GetWindowTextLengthW(hwnd);
                std::wstring txt(static_cast<size_t>(std::max(0, len)), L'\0');
                if (len > 0) GetWindowTextW(hwnd, txt.data(), len + 1);
                host->emit_json("{\"cmd\":\"save_settings\",\"searchUrl\":\"" + json_escape(wide_to_utf8(txt)) + "\"}");
                return 0;
            }
            if ((GetKeyState(VK_CONTROL) & 0x8000) && wparam == 'A') {
                SendMessageW(hwnd, EM_SETSEL, 0, -1);
                return 0;
            }
            break;
        case WM_CHAR:
            if (wparam == '\r' || wparam == '\n') return 0;
            break;
        default:
            break;
    }
    return CallWindowProcW(host->orig_search_edit_proc, hwnd, msg, wparam, lparam);
}

LRESULT CALLBACK find_edit_subclass_proc(HWND hwnd, UINT msg, WPARAM wparam, LPARAM lparam) {
    auto* host = reinterpret_cast<FeatherToolbarHost*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    if (!host || !host->orig_find_edit_proc) {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    switch (msg) {
        case WM_SETFOCUS:
            host->find_edit_focused = true;
            InvalidateRect(host->hwnd, nullptr, FALSE);
            break;
        case WM_KILLFOCUS:
            host->find_edit_focused = false;
            InvalidateRect(host->hwnd, nullptr, FALSE);
            break;
        case WM_KEYDOWN:
            if (wparam == VK_RETURN) {
                const bool shift = (GetKeyState(VK_SHIFT) & 0x8000) != 0;
                host->emit_json(shift ? "{\"cmd\":\"find_step\",\"forward\":false}"
                                      : "{\"cmd\":\"find_step\",\"forward\":true}");
                return 0;
            }
            if (wparam == VK_ESCAPE) {
                host->emit_json("{\"cmd\":\"find_close\"}");
                return 0;
            }
            if ((GetKeyState(VK_CONTROL) & 0x8000) && wparam == 'A') {
                SendMessageW(hwnd, EM_SETSEL, 0, -1);
                return 0;
            }
            if (dispatch_shortcut_if_matched(host, wparam)) {
                return 0;
            }
            break;
        case WM_CHAR:
            if (wparam == '\r' || wparam == '\n' || wparam == 0x1B) return 0;
            break;
        default:
            break;
    }
    return CallWindowProcW(host->orig_find_edit_proc, hwnd, msg, wparam, lparam);
}

LRESULT CALLBACK toolbar_wnd_proc(HWND hwnd, UINT msg, WPARAM wparam, LPARAM lparam) {
    auto* host = reinterpret_cast<FeatherToolbarHost*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    if (!host) return DefWindowProcW(hwnd, msg, wparam, lparam);

    switch (msg) {
        case WM_ERASEBKGND:
            return 1;
        case WM_PAINT: {
            PAINTSTRUCT ps{};
            HDC hdc = BeginPaint(hwnd, &ps);
            RECT rc{};
            GetClientRect(hwnd, &rc);
            if (hdc && rc.right > rc.left && rc.bottom > rc.top) {
                host->paint(hdc, rc.right - rc.left, rc.bottom - rc.top);
            }
            EndPaint(hwnd, &ps);
            return 0;
        }
        case WM_SIZE: {
            const UINT new_dpi = GetDpiForWindow(hwnd);
            if (new_dpi != 0 && new_dpi != host->dpi) {
                host->dpi = new_dpi;
                host->recreate_fonts();
            }
            InvalidateRect(hwnd, nullptr, FALSE);
            return 0;
        }
        case WM_CTLCOLOREDIT: {
            HDC hdc = reinterpret_cast<HDC>(wparam);
            HWND ctrl = reinterpret_cast<HWND>(lparam);
            SetTextColor(hdc, kColText);
            bool white_bg = false;
            if (ctrl == host->edit_hwnd) white_bg = host->edit_focused;
            else if (ctrl == host->search_edit_hwnd) white_bg = host->search_edit_focused;
            else if (ctrl == host->find_edit_hwnd) white_bg = true;
            SetBkColor(hdc, white_bg ? kColCardBg : kColField);
            return reinterpret_cast<LRESULT>(white_bg ? host->brush_bar : host->brush_field);
        }
        case WM_COMMAND: {
            const int cid = LOWORD(wparam);
            const int code = HIWORD(wparam);
            if (cid == kEditControlId && code == EN_CHANGE) {
                host->try_inline_autocomplete();
                return 0;
            }
            if (cid == kFindEditControlId && code == EN_CHANGE && host->find_edit_hwnd) {
                const int len = GetWindowTextLengthW(host->find_edit_hwnd);
                std::wstring txt(static_cast<size_t>(std::max(0, len)), L'\0');
                if (len > 0) GetWindowTextW(host->find_edit_hwnd, txt.data(), len + 1);
                host->emit_json("{\"cmd\":\"find_query\",\"query\":\"" + json_escape(wide_to_utf8(txt)) + "\"}");
                return 0;
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        case WM_MOUSEMOVE: {
            if (!host->tracking_mouse) {
                TRACKMOUSEEVENT tme{sizeof(tme), TME_LEAVE, hwnd, 0};
                TrackMouseEvent(&tme);
                host->tracking_mouse = true;
            }
            const int idx = host->hit_test(GET_X_LPARAM(lparam), GET_Y_LPARAM(lparam));
            if (idx != host->hover_index) {
                host->hover_index = idx;
                InvalidateRect(hwnd, nullptr, FALSE);
            }
            return 0;
        }
        case WM_MOUSELEAVE:
            host->tracking_mouse = false;
            if (host->hover_index != -1) {
                host->hover_index = -1;
                InvalidateRect(hwnd, nullptr, FALSE);
            }
            return 0;
        case WM_SETCURSOR:
            if (LOWORD(lparam) == HTCLIENT) {
                if (host->hover_index >= 0 && host->hover_index < static_cast<int>(host->zones.size())) {
                    const auto kind = host->zones[static_cast<size_t>(host->hover_index)].kind;
                    if (kind == HitKind::AddressWrap || kind == HitKind::FindWrap || kind == HitKind::SettingSearchWrap) {
                        SetCursor(LoadCursorW(nullptr, IDC_IBEAM));
                        return TRUE;
                    }
                    if (kind != HitKind::None) {
                        SetCursor(LoadCursorW(nullptr, IDC_HAND));
                        return TRUE;
                    }
                }
                SetCursor(LoadCursorW(nullptr, IDC_ARROW));
                return TRUE;
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        case WM_LBUTTONDOWN:
            host->handle_click(GET_X_LPARAM(lparam), GET_Y_LPARAM(lparam), false);
            return 0;
        case WM_MBUTTONDOWN:
            host->handle_click(GET_X_LPARAM(lparam), GET_Y_LPARAM(lparam), true);
            return 0;
        case WM_KEYDOWN:
        case WM_SYSKEYDOWN:
            if (dispatch_shortcut_if_matched(host, wparam)) {
                return 0;
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        default:
            return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
}

bool ensure_toolbar_class() {
    static ATOM atom = 0;
    if (atom != 0) return true;
    WNDCLASSEXW cls{};
    cls.cbSize = sizeof(cls);
    cls.style = CS_HREDRAW | CS_VREDRAW;
    cls.lpfnWndProc = toolbar_wnd_proc;
    cls.hInstance = GetModuleHandleW(nullptr);
    cls.hCursor = LoadCursorW(nullptr, IDC_ARROW);
    cls.lpszClassName = kToolbarClassName;
    atom = RegisterClassExW(&cls);
    return atom != 0 || GetLastError() == ERROR_CLASS_ALREADY_EXISTS;
}

}  // namespace

extern "C" FeatherToolbarHost* feather_toolbar_create(
    void* parent_hwnd,
    int32_t x,
    int32_t y,
    int32_t width,
    int32_t height,
    FeatherToolbarUiCallback callback,
    void* user_data) {
    if (!parent_hwnd || !ensure_toolbar_class()) return nullptr;

    auto* host = new (std::nothrow) FeatherToolbarHost();
    if (!host) return nullptr;
    host->callback = callback;
    host->user_data = user_data;
    host->brush_field = CreateSolidBrush(kColField);
    host->brush_bar = CreateSolidBrush(kColCardBg);

    const int safe_w = width > 0 ? width : 1;
    const int safe_h = height > 0 ? height : 1;
    HWND hwnd = CreateWindowExW(
        0,
        kToolbarClassName,
        L"",
        WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN,
        x,
        y,
        safe_w,
        safe_h,
        reinterpret_cast<HWND>(parent_hwnd),
        nullptr,
        GetModuleHandleW(nullptr),
        nullptr);
    if (!hwnd) {
        DeleteObject(host->brush_field);
        DeleteObject(host->brush_bar);
        delete host;
        return nullptr;
    }

    host->hwnd = hwnd;
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(host));
    const UINT dpi = GetDpiForWindow(hwnd);
    host->dpi = dpi ? dpi : 96;

    HWND edit = CreateWindowExW(
        0,
        L"EDIT",
        L"",
        WS_CHILD | WS_VISIBLE | ES_LEFT | ES_AUTOHSCROLL,
        0,
        0,
        100,
        20,
        hwnd,
        reinterpret_cast<HMENU>(static_cast<INT_PTR>(kEditControlId)),
        GetModuleHandleW(nullptr),
        nullptr);
    if (edit) {
        host->edit_hwnd = edit;
        SetWindowLongPtrW(edit, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(host));
        host->orig_edit_proc = reinterpret_cast<WNDPROC>(
            SetWindowLongPtrW(edit, GWLP_WNDPROC, reinterpret_cast<LONG_PTR>(edit_subclass_proc)));
    }

    HWND sedit = CreateWindowExW(
        0, L"EDIT", L"", WS_CHILD | ES_LEFT | ES_AUTOHSCROLL,
        0, 0, 100, 20, hwnd,
        reinterpret_cast<HMENU>(static_cast<INT_PTR>(kSearchEditControlId)),
        GetModuleHandleW(nullptr), nullptr);
    if (sedit) {
        host->search_edit_hwnd = sedit;
        SetWindowLongPtrW(sedit, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(host));
        host->orig_search_edit_proc = reinterpret_cast<WNDPROC>(
            SetWindowLongPtrW(sedit, GWLP_WNDPROC, reinterpret_cast<LONG_PTR>(search_edit_subclass_proc)));
    }

    HWND fedit = CreateWindowExW(
        0, L"EDIT", L"", WS_CHILD | ES_LEFT | ES_AUTOHSCROLL,
        0, 0, 100, 20, hwnd,
        reinterpret_cast<HMENU>(static_cast<INT_PTR>(kFindEditControlId)),
        GetModuleHandleW(nullptr), nullptr);
    if (fedit) {
        host->find_edit_hwnd = fedit;
        SetWindowLongPtrW(fedit, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(host));
        host->orig_find_edit_proc = reinterpret_cast<WNDPROC>(
            SetWindowLongPtrW(fedit, GWLP_WNDPROC, reinterpret_cast<LONG_PTR>(find_edit_subclass_proc)));
    }

    host->recreate_fonts();
    host->compute_layout(safe_w, safe_h);
    return host;
}

extern "C" void feather_toolbar_destroy(FeatherToolbarHost* host) {
    if (!host) return;
    if (host->search_edit_hwnd) {
        if (host->orig_search_edit_proc) {
            SetWindowLongPtrW(host->search_edit_hwnd, GWLP_WNDPROC, reinterpret_cast<LONG_PTR>(host->orig_search_edit_proc));
        }
        DestroyWindow(host->search_edit_hwnd);
        host->search_edit_hwnd = nullptr;
    }
    if (host->find_edit_hwnd) {
        if (host->orig_find_edit_proc) {
            SetWindowLongPtrW(host->find_edit_hwnd, GWLP_WNDPROC, reinterpret_cast<LONG_PTR>(host->orig_find_edit_proc));
        }
        DestroyWindow(host->find_edit_hwnd);
        host->find_edit_hwnd = nullptr;
    }
    if (host->edit_hwnd) {
        if (host->orig_edit_proc) {
            SetWindowLongPtrW(
                host->edit_hwnd, GWLP_WNDPROC, reinterpret_cast<LONG_PTR>(host->orig_edit_proc));
        }
        SetWindowLongPtrW(host->edit_hwnd, GWLP_USERDATA, 0);
        DestroyWindow(host->edit_hwnd);
        host->edit_hwnd = nullptr;
    }
    if (host->hwnd) {
        SetWindowLongPtrW(host->hwnd, GWLP_USERDATA, 0);
        DestroyWindow(host->hwnd);
        host->hwnd = nullptr;
    }
    if (host->font_ui) DeleteObject(host->font_ui);
    if (host->font_ui_bold) DeleteObject(host->font_ui_bold);
    if (host->font_small) DeleteObject(host->font_small);
    if (host->font_title) DeleteObject(host->font_title);
    if (host->font_stat) DeleteObject(host->font_stat);
    if (host->brush_field) DeleteObject(host->brush_field);
    if (host->brush_bar) DeleteObject(host->brush_bar);
    delete host;
}

extern "C" void feather_toolbar_set_bounds(
    FeatherToolbarHost* host,
    int32_t x,
    int32_t y,
    int32_t width,
    int32_t height) {
    if (!host || !host->hwnd) return;
    const int safe_w = width > 0 ? width : 1;
    const int safe_h = height > 0 ? height : 1;
    SetWindowPos(host->hwnd, HWND_TOP, x, y, safe_w, safe_h, SWP_NOACTIVATE);
    host->compute_layout(safe_w, safe_h);
    InvalidateRect(host->hwnd, nullptr, FALSE);
}

extern "C" void feather_toolbar_set_visible(FeatherToolbarHost* host, int32_t visible) {
    if (!host || !host->hwnd) return;
    ShowWindow(host->hwnd, visible ? SW_SHOWNOACTIVATE : SW_HIDE);
}

extern "C" void feather_toolbar_focus(FeatherToolbarHost* host) {
    if (!host || !host->hwnd) return;
    SetFocus(host->hwnd);
}

extern "C" void feather_toolbar_focus_address(FeatherToolbarHost* host) {
    if (!host || !host->edit_hwnd) return;
    SetFocus(host->edit_hwnd);
    SendMessageW(host->edit_hwnd, EM_SETSEL, 0, -1);
}

extern "C" void feather_toolbar_focus_find(FeatherToolbarHost* host) {
    if (!host || !host->find_edit_hwnd) return;
    ShowWindow(host->find_edit_hwnd, SW_SHOW);
    SetFocus(host->find_edit_hwnd);
    SendMessageW(host->find_edit_hwnd, EM_SETSEL, 0, -1);
}

extern "C" void feather_toolbar_set_state(FeatherToolbarHost* host, const FeatherToolbarState* st) {
    if (!host || !host->hwnd || !st) return;

    host->tabs.clear();
    host->tabs.reserve(st->tab_count);
    for (size_t i = 0; i < st->tab_count; ++i) {
        const auto& src = st->tabs[i];
        TabItem item;
        item.id = src.id;
        item.title = utf8_to_wide(src.title_utf8, src.title_len);
        item.state = src.state;
        item.loading = src.loading != 0;
        item.audible = src.audible != 0;
        host->tabs.push_back(std::move(item));
    }
    host->bookmarks.clear();
    if (st->bookmarks && st->bookmark_count > 0) {
        host->bookmarks.reserve(st->bookmark_count);
        for (size_t i = 0; i < st->bookmark_count; ++i) {
            const auto& b = st->bookmarks[i];
            BookmarkItem item;
            item.title = utf8_to_wide(b.title_utf8, b.title_len);
            if (b.url_utf8 && b.url_len > 0) {
                item.url.assign(reinterpret_cast<const char*>(b.url_utf8), b.url_len);
            }
            host->bookmarks.push_back(std::move(item));
        }
    }
    host->suggestions.clear();
    if (st->suggestions && st->suggestion_count > 0) {
        host->suggestions.reserve(st->suggestion_count);
        for (size_t i = 0; i < st->suggestion_count; ++i) {
            const auto& s = st->suggestions[i];
            if (s.utf8 && s.len > 0) {
                host->suggestions.push_back(utf8_to_wide(s.utf8, s.len));
            }
        }
    }
    const bool tab_changed = (host->active_tab_id != st->active_tab_id);
    const bool settings_changed = (host->settings_open != (st->settings_open != 0));
    host->active_tab_id = st->active_tab_id;
    host->current_url = utf8_to_wide(st->url_utf8, st->url_len);
    host->status_msg = utf8_to_wide(st->status_utf8, st->status_len);
    if (st->search_url_utf8 && st->search_url_len > 0) {
        host->search_url.assign(reinterpret_cast<const char*>(st->search_url_utf8), st->search_url_len);
    }
    host->blank = st->blank != 0;
    host->settings_open = st->settings_open != 0;
    host->find_open = st->find_open != 0;
    host->is_bookmarked = st->is_bookmarked != 0;
    host->can_back = st->can_back != 0;
    host->can_forward = st->can_forward != 0;
    host->loading = st->loading != 0;
    host->blocker_enabled = st->blocker_enabled != 0;
    host->restore_session = st->restore_session != 0;
    host->is_webview2 = st->is_webview2 != 0;
    host->find_current = st->find_current;
    host->find_total = st->find_total;
    host->zoom_pct = st->zoom_pct ? st->zoom_pct : 100;
    host->blocked_tab = st->blocked_tab;
    host->blocked_total = st->blocked_total;
    host->memory_mb = st->memory_mb;
    host->commit_mb = st->commit_mb;
    host->process_count = st->process_count;
    host->suspend_secs = st->suspend_secs;
    host->discard_secs = st->discard_secs;
    host->budget_mb = st->budget_mb;

    host->sync_edit_text(tab_changed);
    if (host->settings_open) {
        host->sync_search_edit_text(settings_changed);
    }
    RECT rc{};
    GetClientRect(host->hwnd, &rc);
    if (rc.right > rc.left && rc.bottom > rc.top) {
        host->compute_layout(rc.right - rc.left, rc.bottom - rc.top);
    }
    InvalidateRect(host->hwnd, nullptr, FALSE);
}
