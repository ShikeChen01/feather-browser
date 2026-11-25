// Fonts and text measurement over DirectWrite.
//
// A font is a DirectWrite text format: the family that was picked from the
// description plus weight, style and size, in the system's font collection or
// in a library's (fonts.cpp). Text is laid out with IDWriteTextLayout, which
// shapes it, applies the system font fallback (so any script gets glyphs
// whatever the family is, a loaded one included), and reports the advance of
// every cluster.

#include "common.h"

#include <algorithm>
#include <cmath>

namespace {

constexpr size_t kMaxFamilyBytes = 256;

struct Generic {
    const wchar_t* name;
    const wchar_t* fonts[2];  // tried in order; the second may be null
};

// CSS generic families and the Windows fonts they stand for.
const Generic kGenerics[] = {
    {L"serif", {L"Times New Roman", L"Georgia"}},
    {L"sans-serif", {L"Arial", L"Segoe UI"}},
    {L"monospace", {L"Consolas", L"Courier New"}},
    {L"cursive", {L"Comic Sans MS", L"Segoe Script"}},
    {L"fantasy", {L"Impact", nullptr}},
    {L"system-ui", {L"Segoe UI", nullptr}},
    {L"ui-sans-serif", {L"Segoe UI", nullptr}},
    {L"ui-serif", {L"Cambria", L"Times New Roman"}},
    {L"ui-monospace", {L"Cascadia Mono", L"Consolas"}},
    {L"emoji", {L"Segoe UI Emoji", nullptr}},
    {L"math", {L"Cambria Math", nullptr}},
    {L"fangsong", {L"FangSong", nullptr}},
};

// Used when nothing in the description is installed.
const wchar_t* const kLastResort[] = {L"Times New Roman", L"Segoe UI", L"Arial"};

bool same_name(const wchar_t* a, const wchar_t* b) {
    return CompareStringOrdinal(a, -1, b, -1, TRUE) == CSTR_EQUAL;
}

bool is_space(wchar_t c) { return c == L' ' || (c >= 0x09 && c <= 0x0D); }

struct Match {
    ComPtr<IDWriteFontFamily> family;
    ComPtr<IDWriteFont> font;
    std::shared_ptr<fg::FontSnapshot> snapshot;  // set when the family is a library's
    DWRITE_FONT_WEIGHT weight = DWRITE_FONT_WEIGHT_NORMAL;
    DWRITE_FONT_STRETCH stretch = DWRITE_FONT_STRETCH_NORMAL;
    DWRITE_FONT_STYLE style = DWRITE_FONT_STYLE_NORMAL;
    bool found = false;
};

// Whether `name` is one of the family names GDI knows `font` by.
HRESULT has_gdi_name(IDWriteFont* font, const wchar_t* name, bool* out) {
    *out = false;
    ComPtr<IDWriteLocalizedStrings> names;
    BOOL exists = FALSE;
    HRESULT hr = font->GetInformationalStrings(DWRITE_INFORMATIONAL_STRING_WIN32_FAMILY_NAMES,
                                               &names, &exists);
    if (FAILED(hr)) return hr;
    if (!exists || !names) return S_OK;
    std::wstring text;
    for (UINT32 i = 0; i < names->GetCount(); ++i) {
        UINT32 length = 0;
        hr = names->GetStringLength(i, &length);
        if (FAILED(hr)) return hr;
        text.resize(size_t{length} + 1);
        hr = names->GetString(i, text.data(), length + 1);
        if (FAILED(hr)) return hr;
        if (same_name(text.c_str(), name)) {
            *out = true;
            return S_OK;
        }
    }
    return S_OK;
}

// Looks `name` up in a collection as DirectWrite groups fonts: one family per
// design ("Segoe UI"), with weight, width and slope as attributes. A name the
// collection does not have is not an error: `match->found` stays false.
HRESULT find_in_collection(IDWriteFontCollection* collection, const wchar_t* name,
                           DWRITE_FONT_WEIGHT weight, DWRITE_FONT_STYLE style, Match* match) {
    UINT32 index = 0;
    BOOL exists = FALSE;
    HRESULT hr = collection->FindFamilyName(name, &index, &exists);
    if (FAILED(hr) || !exists) return hr;
    hr = collection->GetFontFamily(index, &match->family);
    if (FAILED(hr)) return hr;
    hr = match->family->GetFirstMatchingFont(weight, DWRITE_FONT_STRETCH_NORMAL, style,
                                             &match->font);
    if (FAILED(hr)) return hr;
    match->weight = weight;
    match->stretch = DWRITE_FONT_STRETCH_NORMAL;
    match->style = style;
    match->found = true;
    return S_OK;
}

// Looks `name` up in the fonts of a library.
HRESULT find_in_library(const std::shared_ptr<fg::FontSnapshot>& snapshot, const wchar_t* name,
                        DWRITE_FONT_WEIGHT weight, DWRITE_FONT_STYLE style, Match* match) {
    const HRESULT hr =
        find_in_collection(snapshot->collection.Get(), name, weight, style, match);
    if (SUCCEEDED(hr) && match->found) match->snapshot = snapshot;
    return hr;
}

// Looks `name` up in the system fonts.
HRESULT find_in_system(FgContext* ctx, const wchar_t* name, DWRITE_FONT_WEIGHT weight,
                       DWRITE_FONT_STYLE style, Match* match) {
    HRESULT hr = find_in_collection(ctx->fonts.Get(), name, weight, style, match);
    if (FAILED(hr) || match->found) return hr;

    // Then as GDI and most web pages name them, where "Arial Black" and
    // "Segoe UI Light" are families of their own. DirectWrite files those
    // under "Arial" and "Segoe UI" with a weight, which is what we keep.
    LOGFONTW logfont{};
    if (wcslen(name) >= LF_FACESIZE) return S_OK;
    wcscpy_s(logfont.lfFaceName, name);
    logfont.lfWeight = weight;
    logfont.lfItalic = style != DWRITE_FONT_STYLE_NORMAL;
    logfont.lfCharSet = DEFAULT_CHARSET;
    ComPtr<IDWriteFont> font;
    if (FAILED(ctx->gdi->CreateFontFromLOGFONT(&logfont, &font)) || !font) return S_OK;
    bool matches = false;
    hr = has_gdi_name(font.Get(), name, &matches);
    if (FAILED(hr)) return hr;
    if (!matches) return S_OK;
    hr = font->GetFontFamily(&match->family);
    if (FAILED(hr)) return hr;
    match->font = font;
    match->weight = font->GetWeight();
    match->stretch = font->GetStretch();
    match->style = style;
    match->found = true;
    return S_OK;
}

HRESULT family_display_name(IDWriteFontFamily* family, std::wstring* out) {
    ComPtr<IDWriteLocalizedStrings> names;
    const HRESULT hr = family->GetFamilyNames(&names);
    if (FAILED(hr)) return hr;
    return fg::localized_text(names.Get(), out);
}

FgFontMetrics scaled_metrics(IDWriteFont* font, float size) {
    DWRITE_FONT_METRICS design{};
    font->GetMetrics(&design);
    FgFontMetrics out{};
    if (design.designUnitsPerEm == 0) return out;
    // Multiplied before dividing, in double, so that a metric which is a
    // whole number of pixels comes out as exactly that: 800 units of 1000 at
    // 20 px is 16, not 15.999999.
    const double em = design.designUnitsPerEm;
    const auto px = [&](double units) { return static_cast<float>(units * size / em); };
    out.ascent = px(design.ascent);
    out.descent = px(design.descent);
    out.line_gap = px(design.lineGap);
    out.x_height = design.xHeight ? px(design.xHeight) : size * 0.5f;
    out.cap_height = px(design.capHeight);
    // DirectWrite measures both upwards from the baseline to the top edge.
    out.underline_offset = -px(design.underlinePosition);
    out.underline_thickness = px(design.underlineThickness);
    out.strikethrough_offset = -px(design.strikethroughPosition);
    out.strikethrough_thickness = px(design.strikethroughThickness);
    return out;
}

}  // namespace

namespace fg {

std::wstring family_name(const FgStr& item) {
    if (!item.ptr || item.len == 0 || item.len > kMaxFamilyBytes) return {};
    const Utf16 wide(item.ptr, item.len, false);
    const wchar_t* first = wide.data();
    const wchar_t* last = first + wide.size();
    while (first < last && is_space(*first)) ++first;
    while (last > first && is_space(last[-1])) --last;
    return std::wstring(first, last);
}

HRESULT localized_text(IDWriteLocalizedStrings* strings, std::wstring* out) {
    out->clear();
    if (!strings || strings->GetCount() == 0) return S_OK;
    UINT32 index = 0;
    BOOL exists = FALSE;
    HRESULT hr = strings->FindLocaleName(kLocale, &index, &exists);
    if (FAILED(hr)) return hr;
    if (!exists) index = 0;
    UINT32 length = 0;
    hr = strings->GetStringLength(index, &length);
    if (FAILED(hr)) return hr;
    out->resize(size_t{length} + 1);
    hr = strings->GetString(index, out->data(), length + 1);
    if (FAILED(hr)) return hr;
    out->resize(length);
    return S_OK;
}

std::string to_utf8(const std::wstring& wide) {
    if (wide.empty()) return {};
    const int size = static_cast<int>(wide.size());
    const int needed =
        WideCharToMultiByte(CP_UTF8, 0, wide.data(), size, nullptr, 0, nullptr, nullptr);
    if (needed <= 0) return {};
    std::string out(static_cast<size_t>(needed), '\0');
    WideCharToMultiByte(CP_UTF8, 0, wide.data(), size, out.data(), needed, nullptr, nullptr);
    return out;
}

HRESULT make_layout(const FgFont* font, const Utf16& text, IDWriteTextLayout** out) {
    // The format never wraps, so the box size only has to be valid.
    constexpr float kExtent = 1.0e6f;
    return font->ctx->dwrite->CreateTextLayout(text.data(), text.size(), font->format.Get(),
                                               kExtent, kExtent, out);
}

}  // namespace fg

extern "C" FgStatus fg_font_create(FgContext* ctx, FgFontLibrary* library,
                                   const FgFontDesc* desc, FgFont** out) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(out);
        *out = nullptr;
        FG_REQUIRE(ctx && desc);
        FG_ON_THREAD(ctx);
        FG_REQUIRE(!library || library->ctx == ctx);
        FG_REQUIRE(desc->family_count == 0 || desc->families);
        FG_REQUIRE(std::isfinite(desc->size) && desc->size >= 0.0f);

        const auto weight =
            static_cast<DWRITE_FONT_WEIGHT>(std::clamp<int>(desc->weight, 1, 999));
        const DWRITE_FONT_STYLE style =
            desc->italic ? DWRITE_FONT_STYLE_ITALIC : DWRITE_FONT_STYLE_NORMAL;

        std::shared_ptr<fg::FontSnapshot> loaded;
        if (library) FG_HR(fg::library_snapshot(library, &loaded), FG_ERR_DWRITE);

        Match match;
        for (size_t i = 0; i < desc->family_count && !match.found; ++i) {
            const std::wstring name = fg::family_name(desc->families[i]);
            if (name.empty()) continue;
            const Generic* generic = nullptr;
            for (const Generic& candidate : kGenerics) {
                if (same_name(candidate.name, name.c_str())) generic = &candidate;
            }
            if (!generic) {
                // A loaded font hides an installed one of the same name.
                if (loaded) {
                    FG_HR(find_in_library(loaded, name.c_str(), weight, style, &match),
                          FG_ERR_DWRITE);
                    if (match.found) break;
                }
                FG_HR(find_in_system(ctx, name.c_str(), weight, style, &match), FG_ERR_DWRITE);
                continue;
            }
            // Generic names stand for installed fonts only.
            for (const wchar_t* font : generic->fonts) {
                if (!font || match.found) break;
                FG_HR(find_in_system(ctx, font, weight, style, &match), FG_ERR_DWRITE);
            }
        }
        for (const wchar_t* name : kLastResort) {
            if (match.found) break;
            FG_HR(find_in_system(ctx, name, weight, style, &match), FG_ERR_DWRITE);
        }
        if (!match.found) {
            // Not even the fonts Windows ships with: take whatever is first.
            if (ctx->fonts->GetFontFamilyCount() == 0) {
                return fg::fail(FG_ERR_DWRITE, DWRITE_E_NOFONT);
            }
            FG_HR(ctx->fonts->GetFontFamily(0, &match.family), FG_ERR_DWRITE);
            FG_HR(match.family->GetFirstMatchingFont(weight, DWRITE_FONT_STRETCH_NORMAL, style,
                                                     &match.font),
                  FG_ERR_DWRITE);
            match.weight = weight;
            match.style = style;
        }

        std::wstring family;
        FG_HR(family_display_name(match.family.Get(), &family), FG_ERR_DWRITE);

        auto font = std::make_unique<FgFont>();
        font->ctx = ctx;
        font->family = fg::to_utf8(family);
        font->snapshot = match.snapshot;
        if (desc->size > 0.0f) {
            // A null collection is the system's.
            IDWriteFontCollection* collection =
                match.snapshot ? match.snapshot->collection.Get() : nullptr;
            FG_HR(ctx->dwrite->CreateTextFormat(family.c_str(), collection, match.weight,
                                                match.style, match.stretch, desc->size,
                                                fg::kLocale, &font->format),
                  FG_ERR_DWRITE);
            FG_HR(font->format->SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP), FG_ERR_DWRITE);
            font->metrics = scaled_metrics(match.font.Get(), desc->size);
        }

        ++ctx->live;
        *out = font.release();
        return FG_OK;
    });
}

extern "C" void fg_font_destroy(FgFont* font) {
    if (!font) return;
    --font->ctx->live;
    delete font;
}

extern "C" FgStatus fg_font_metrics(const FgFont* font, FgFontMetrics* out) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(font && out);
        *out = font->metrics;
        return FG_OK;
    });
}

extern "C" FgStatus fg_font_family(const FgFont* font, char* buf, size_t cap, size_t* out_len) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(font && out_len && (buf || cap == 0));
        *out_len = font->family.size();
        const size_t count = std::min(cap, font->family.size());
        if (count) memcpy(buf, font->family.data(), count);
        return FG_OK;
    });
}

extern "C" FgStatus fg_font_measure(const FgFont* font, const char* utf8, size_t len,
                                    float* advances, size_t cap, size_t* out_count,
                                    float* out_width) {
    return fg::guarded([&]() -> FgStatus {
        if (out_count) *out_count = 0;
        if (out_width) *out_width = 0.0f;
        FG_REQUIRE(font && (utf8 || len == 0) && (advances || cap == 0));
        FG_ON_THREAD(font->ctx);
        if (len > fg::kMaxTextBytes) return fg::fail(FG_ERR_TOO_LARGE, E_INVALIDARG);

        const fg::Utf16 text(utf8, len, true);
        size_t written = 0;
        const auto boundary = [&](double x) {
            if (written < cap) advances[written] = static_cast<float>(x);
            ++written;
        };
        boundary(0.0);

        double x = 0.0;
        uint32_t at = 0;  // UTF-16 position
        if (font->format && text.size() > 0) {
            ComPtr<IDWriteTextLayout> layout;
            FG_HR(fg::make_layout(font, text, &layout), FG_ERR_DWRITE);

            DWRITE_CLUSTER_METRICS few[256];
            std::vector<DWRITE_CLUSTER_METRICS> many;
            const DWRITE_CLUSTER_METRICS* clusters = few;
            UINT32 count = 0;
            HRESULT hr = layout->GetClusterMetrics(few, ARRAYSIZE(few), &count);
            if (hr == E_NOT_SUFFICIENT_BUFFER) {
                many.resize(count);
                clusters = many.data();
                hr = layout->GetClusterMetrics(many.data(), count, &count);
            }
            FG_HR(hr, FG_ERR_DWRITE);

            // Clusters come in logical order. Each one's advance is shared
            // equally by the characters in it.
            for (UINT32 i = 0; i < count && at < text.size(); ++i) {
                const uint32_t end = std::min(text.size(), at + clusters[i].length);
                uint32_t chars = 0;
                for (uint32_t unit = at; unit < end; ++unit) {
                    if (!fg::is_low_surrogate(text.data()[unit])) ++chars;
                }
                const double width = std::max(0.0f, clusters[i].width);
                for (uint32_t k = 1; k <= chars; ++k) boundary(x + width * k / chars);
                x += width;
                at = end;
            }
        }
        // A zero-size font, or text DirectWrite reported no cluster for.
        for (; at < text.size(); ++at) {
            if (!fg::is_low_surrogate(text.data()[at])) boundary(x);
        }

        if (out_count) *out_count = written;
        if (out_width) *out_width = static_cast<float>(x);
        return FG_OK;
    });
}
