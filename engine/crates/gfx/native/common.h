// Declarations shared by the C++ sources. Not part of the ABI.
#pragma once

#include "feather_gfx.h"

#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>

#include <d2d1.h>
#include <dwrite_3.h>
#include <objbase.h>
#include <wincodec.h>
#include <wrl/client.h>

#include <memory>
#include <new>
#include <string>
#include <vector>

using Microsoft::WRL::ComPtr;

// One per thread that uses the library: the factories everything else is made
// from, and the COM initialisation they need.
struct FgContext {
    DWORD thread_id = 0;
    bool com_owned = false;  // CoInitializeEx succeeded here and must be balanced
    uint32_t live = 0;       // fonts, libraries, surfaces and images not yet destroyed
    ComPtr<IDWriteFactory> dwrite;
    ComPtr<IDWriteFontCollection> fonts;
    ComPtr<IDWriteGdiInterop> gdi;
    ComPtr<ID2D1Factory> d2d;
    ComPtr<IWICImagingFactory> wic;

    FgContext() = default;
    FgContext(const FgContext&) = delete;
    FgContext& operator=(const FgContext&) = delete;
    ~FgContext();
};

namespace fg {

// One face of a loaded font file, as its library knows it.
struct LoadedFace {
    std::string family;  // the name it is registered under, UTF-8
    uint16_t weight = 400;
    uint8_t style = FG_STYLE_NORMAL;
    bool own_name = true;  // false when the caller chose the name
};

// One loaded font file. DirectWrite holds a copy of its bytes for as long as
// the loader lives, so the bytes go when the last owner of this struct does:
// the library, and every font made while the file was in the library.
struct FontSource {
    ComPtr<IDWriteFactory5> factory;
    ComPtr<IDWriteInMemoryFontFileLoader> loader;  // registered with `factory`
    ComPtr<IDWriteFontSet> set;  // the faces, under the names they are registered with
    std::vector<LoadedFace> faces;

    FontSource() = default;
    FontSource(const FontSource&) = delete;
    FontSource& operator=(const FontSource&) = delete;
    ~FontSource();
};

// The fonts a library held at one moment, as a DirectWrite collection. A font
// keeps the snapshot it was matched in, so adding to, removing from or
// destroying the library never takes a font's data away.
struct FontSnapshot {
    // Declared first, so released last: the collection refers to these files.
    std::vector<std::shared_ptr<FontSource>> sources;
    ComPtr<IDWriteFontSet> set;
    ComPtr<IDWriteFontCollection1> collection;
};

}  // namespace fg

struct FgFontLibrary {
    FgContext* ctx = nullptr;
    ComPtr<IDWriteFactory5> factory;
    uint32_t next_id = 1;
    std::vector<std::pair<uint32_t, std::shared_ptr<fg::FontSource>>> sources;  // oldest first
    std::shared_ptr<fg::FontSnapshot> snapshot;  // null after the sources changed
};

struct FgFont {
    FgContext* ctx = nullptr;
    // For a font from a library. Declared before `format`, which uses its
    // collection, so that it is released after it.
    std::shared_ptr<fg::FontSnapshot> snapshot;
    ComPtr<IDWriteTextFormat> format;  // null when the size is 0
    FgFontMetrics metrics{};
    std::string family;  // the family that was chosen, UTF-8
};

struct FgImage {
    FgContext* ctx = nullptr;
    ComPtr<IWICBitmap> bitmap;  // 32-bit premultiplied BGRA
    uint32_t width = 0;
    uint32_t height = 0;
};

namespace fg {

// Longest text run, in UTF-8 bytes, that is measured or drawn in one call.
constexpr size_t kMaxTextBytes = size_t{1} << 24;

// Records `hr` for fg_last_hresult and returns `status`.
FgStatus fail(FgStatus status, HRESULT hr) noexcept;

// The status for a failed HRESULT from the given subsystem (one of the
// FG_ERR_* codes). Out-of-memory is reported as such whatever the subsystem.
FgStatus fail_hr(HRESULT hr, FgStatus subsystem) noexcept;

// Runs an ABI function body so that no exception escapes it.
template <typename Body>
FgStatus guarded(Body&& body) noexcept {
    try {
        return body();
    } catch (const std::bad_alloc&) {
        return fail(FG_ERR_OUT_OF_MEMORY, E_OUTOFMEMORY);
    } catch (...) {
        return fail(FG_ERR_INTERNAL, E_UNEXPECTED);
    }
}

// UTF-8 decoded to UTF-16, on the stack for short runs. Invalid bytes become
// U+FFFD, one each, so lone surrogates never appear in the result.
class Utf16 {
public:
    // With `single_line`, tabs and line-break characters become spaces.
    Utf16(const char* utf8, size_t len, bool single_line);
    Utf16(const Utf16&) = delete;
    Utf16& operator=(const Utf16&) = delete;

    const wchar_t* data() const { return data_; }
    uint32_t size() const { return size_; }    // UTF-16 code units
    uint32_t chars() const { return chars_; }  // Unicode scalar values

private:
    static constexpr size_t kStack = 256;
    wchar_t stack_[kStack];
    std::unique_ptr<wchar_t[]> heap_;
    wchar_t* data_ = stack_;
    uint32_t size_ = 0;
    uint32_t chars_ = 0;
};

inline bool is_low_surrogate(wchar_t unit) { return unit >= 0xDC00 && unit <= 0xDFFF; }

// The locale names are looked up in, and the one text is shaped for.
inline constexpr wchar_t kLocale[] = L"en-us";

// The string for kLocale, or the first one if there is none; empty for an
// empty list.
HRESULT localized_text(IDWriteLocalizedStrings* strings, std::wstring* out);

std::string to_utf8(const std::wstring& wide);

// A family name given by the caller as UTF-16 without surrounding spaces.
// Empty if it is missing or longer than 256 bytes.
std::wstring family_name(const FgStr& item);

// The library's fonts as they are now: `out` is null when it has none.
HRESULT library_snapshot(FgFontLibrary* library, std::shared_ptr<FontSnapshot>* out);

// A single-line layout of `text` in `font`, which must have a non-zero size.
// Measuring and drawing both go through this, so they always agree.
HRESULT make_layout(const FgFont* font, const Utf16& text, IDWriteTextLayout** out);

// Surfaces and images are premultiplied BGRA inside and straight-alpha RGBA
// at the ABI. Both conversions round to nearest, which makes going out and
// coming back in exact: premultiply(unpremultiply(p)) == p for every stored
// value. (WIC's own converters do not round-trip, so they are not used.)

// round(value * alpha / 255)
inline uint8_t premultiply(uint32_t value, uint32_t alpha) {
    const uint32_t product = value * alpha + 128;
    return static_cast<uint8_t>((product + (product >> 8)) >> 8);
}

// Converts one row of premultiplied BGRA to straight alpha, as RGBA or BGRA.
void unpremultiply_row(const uint8_t* pbgra, uint8_t* out, uint32_t width, bool as_rgba);

// Copies a premultiplied BGRA bitmap to `out` as straight-alpha RGBA rows of
// `width * 4` bytes.
HRESULT read_rgba(IWICBitmap* bitmap, uint32_t width, uint32_t height, uint8_t* out);

}  // namespace fg

// Returns the matching status from the enclosing function if an HRESULT failed.
#define FG_HR(expr, subsystem)                                                      \
    do {                                                                            \
        const HRESULT fg_hr_ = (expr);                                              \
        if (FAILED(fg_hr_)) return ::fg::fail_hr(fg_hr_, (subsystem));              \
    } while (0)

// Rejects a bad argument.
#define FG_REQUIRE(cond)                                                            \
    do {                                                                            \
        if (!(cond)) return ::fg::fail(FG_ERR_INVALID_ARG, E_INVALIDARG);           \
    } while (0)

// Rejects a call from a thread that does not own the context.
#define FG_ON_THREAD(context)                                                       \
    do {                                                                            \
        if ((context)->thread_id != GetCurrentThreadId())                           \
            return ::fg::fail(FG_ERR_WRONG_THREAD, RPC_E_WRONG_THREAD);             \
    } while (0)
