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

#include <cstdint>
#include <memory>
#include <new>
#include <string>
#include <vector>

using Microsoft::WRL::ComPtr;

// One per thread that uses the library: the factories everything else is made
// from, and the COM initialisation they need. DirectWrite state (the factory,
// the system font collection, loaded font files, matched faces and text
// formats) is not here but in the process-wide font cache (cache.cpp), which
// every context holds a reference to.
struct FgContext {
    DWORD thread_id = 0;
    bool com_owned = false;   // CoInitializeEx succeeded here and must be balanced
    bool cache_held = false;  // this context holds a reference to the font cache
    uint32_t live = 0;        // fonts, libraries, surfaces and images not yet destroyed
    ComPtr<IDWriteFactory5> dwrite;  // the font cache's: one for the process
    // Direct2D keeps the glyphs it has rasterised in a cache of the factory,
    // and gives that memory back only with the factory. Surfaces draw with
    // the factory of the current generation. At the end of a drawing with
    // text, when the factory is old enough or what Direct2D kept from
    // carrying out drawing passes `glyph_budget`, a new generation starts:
    // surfaces move to a new factory, and the old one goes with the last
    // surface that used it.
    ComPtr<ID2D1Factory> d2d;
    uint64_t d2d_generation = 1;
    uint64_t glyph_estimate = 0;  // private bytes EndDraw and Flush kept, this generation
    uint64_t glyph_budget = 0;
    uint64_t glyph_generations = 0;  // new generations started for the budget
    uint64_t glyph_generation_ms = 0;  // GetTickCount64 when the last one started
    bool drew_text = false;            // text was drawn in this generation
    std::vector<FgSurface*> surfaces;  // alive, to move to a new generation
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

struct FontFile;  // one distinct font file in the font cache (cache.cpp)

// One font file as a library added it: the shared file, and its faces under
// the names they are registered with there.
struct FontSource {
    std::shared_ptr<FontFile> file;
    ComPtr<IDWriteFontSet> set;
    std::vector<LoadedFace> faces;
    std::string key;  // the file's id and the override, for sharing snapshots

    FontSource() = default;
    FontSource(const FontSource&) = delete;
    FontSource& operator=(const FontSource&) = delete;
    ~FontSource();
};

// The fonts a library held at one moment, as a DirectWrite collection. A font
// keeps the snapshot it was matched in, so adding to, removing from or
// destroying the library never takes a font's data away.
//
// Snapshots are shared while they are alive: libraries that hold the same
// files under the same names in the same order (two pages of one site) get
// the same snapshot, and so share matched faces and text formats.
struct FontSnapshot {
    // Declared first, so released last: the collection refers to these files.
    std::vector<std::shared_ptr<FontSource>> sources;
    ComPtr<IDWriteFontSet> set;
    ComPtr<IDWriteFontCollection1> collection;
    std::string key;  // the sources' keys, newest first
    // Every family name the collection knows, in every language: a request
    // that names none of them gets what it would get without the library,
    // and shares the entries of installed fonts with every other page.
    std::vector<std::wstring> names;

    FontSnapshot() = default;
    FontSnapshot(const FontSnapshot&) = delete;
    FontSnapshot& operator=(const FontSnapshot&) = delete;
    ~FontSnapshot();
};

struct FormatEntry;  // a matched face at one size, shared (cache.cpp)

}  // namespace fg

struct FgFontLibrary {
    FgContext* ctx = nullptr;
    uint32_t next_id = 1;
    std::vector<std::pair<uint32_t, std::shared_ptr<fg::FontSource>>> sources;  // oldest first
    std::shared_ptr<fg::FontSnapshot> snapshot;  // null after the sources changed
    std::string partition;  // which files of the font cache it may share
};

// A handle to a shared entry of the font cache: fonts made from the same
// description and library snapshot share one text format.
struct FgFont {
    FgContext* ctx = nullptr;
    std::shared_ptr<fg::FormatEntry> entry;  // given back through the cache
    // Copies of the entry's parts, for measuring and drawing without the
    // cache's lock. `snapshot` is declared before `format`, which uses its
    // collection, so that it is released after it.
    std::shared_ptr<fg::FontSnapshot> snapshot;  // for a font from a library
    ComPtr<IDWriteTextFormat> format;            // null when the size is 0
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

// ---- The process-wide font cache (cache.cpp) --------------------------------
//
// Everything here is thread-safe: one lock guards the cache's tables, and the
// DirectWrite objects it hands out are shared, read-only, by every thread.

// Takes a reference to the font cache, creating it with the first context of
// the process, and stores the shared DirectWrite factory in `out`.
// `cache_release` gives it back; the last one destroys the cache.
HRESULT cache_acquire(ComPtr<IDWriteFactory5>* out);
void cache_release();

// The cached file with the same bytes, or a new one, checked and parsed. On
// failure returns the status to report (FG_ERR_BAD_FONT, FG_ERR_TOO_LARGE,
// FG_ERR_OUT_OF_MEMORY, ...), with the HRESULT recorded.
// Files are shared only within a partition (empty: shared by all).
FgStatus cache_file(const std::string& partition, const uint8_t* bytes, size_t len,
                    std::shared_ptr<FontFile>* out);

// Lets go of unused files beyond the budget: after a library let go of some.
void cache_sources_released();

// In fonts.cpp: whether every table of an sfnt file is inside it, and what a
// font set says about its faces.
bool font_is_whole(const uint8_t* data, size_t size);
HRESULT describe_faces(IDWriteFontSet* set, bool own_name, std::vector<LoadedFace>* out);

// A cached file's faces under the font's own properties, the set they are
// in, and its id (unique for the life of the process).
IDWriteFontSet* file_set(const FontFile& file);
const std::vector<LoadedFace>& file_faces(const FontFile& file);
uint64_t file_id(const FontFile& file);

// The snapshot alive under `key`, or null; and registering a new one.
std::shared_ptr<FontSnapshot> cache_find_snapshot(const std::string& key);
void cache_put_snapshot(const std::shared_ptr<FontSnapshot>& snapshot);

// What fg_font_create asks for.
struct FontRequest {
    std::shared_ptr<FontSnapshot> library;  // null: installed fonts only
    std::vector<std::wstring> families;     // trimmed names, in order
    DWRITE_FONT_WEIGHT weight = DWRITE_FONT_WEIGHT_NORMAL;
    DWRITE_FONT_STYLE style = DWRITE_FONT_STYLE_NORMAL;
    float size = 0.0f;
};

// Fills `font` from the shared entry for `request`, matching the face and
// making the text format only if no entry has them yet.
FgStatus cache_font(const FontRequest& request, FgFont* font);

// Gives back a font's reference to its entry (fg_font_destroy).
void cache_font_released(FgFont* font);

// The face a request gets, as text.cpp matches it.
struct Matched {
    ComPtr<IDWriteFontFamily> family;
    ComPtr<IDWriteFont> font;
    DWRITE_FONT_WEIGHT weight = DWRITE_FONT_WEIGHT_NORMAL;
    DWRITE_FONT_STRETCH stretch = DWRITE_FONT_STRETCH_NORMAL;
    DWRITE_FONT_STYLE style = DWRITE_FONT_STYLE_NORMAL;
    bool from_library = false;
};

// Matching, in text.cpp. The cache calls it with its lock held, so it must
// not call back into the cache; it gets the system fonts and GDI interop.
HRESULT match_font(const FontRequest& request, IDWriteFontCollection* system,
                   IDWriteGdiInterop* gdi, Matched* out);
HRESULT family_display_name(IDWriteFontFamily* family, std::wstring* out);
FgFontMetrics scaled_metrics(IDWriteFont* font, float size);

// The process's private bytes: a few microseconds, unlike HeapSummary, which
// walks every block of the heap (5 ms with 300,000 of them).
uint64_t private_bytes();

// The glyph cache budget new contexts start with.
uint64_t default_glyph_budget();

// In surface.cpp: starts a new Direct2D factory for `ctx` and moves every
// surface that is not drawing to it; and moves one surface (S_FALSE if it is
// drawing or inside a group, and stays where it is).
HRESULT new_d2d_generation(FgContext* ctx);
HRESULT surface_regenerate(FgSurface* surface);

// A single-line layout of `text` in `font`, which must have a non-zero size.
// Measuring and drawing both go through this, so they always agree.
HRESULT make_layout(const FgFont* font, const Utf16& text, IDWriteTextLayout** out);

// One glyph of upright text in vertical writing (upright.cpp): its face
// (the font's or a fallback's), the glyph with its vertical form when the
// face has one ('vert' / 'vrt2'), and its vertical metrics.
struct UprightGlyph {
    ComPtr<IDWriteFontFace> face;
    float em = 0.0f;              // font size in px
    uint16_t glyph = 0;           // the glyph drawn
    bool vertical = false;        // `glyph` is a vertical form, or the face has vmtx
    uint32_t cell = 0;            // the character (Unicode scalar index) it belongs to
    float advance_width = 0.0f;   // px
    float advance_height = 0.0f;  // px: vmtx, or synthesized by DirectWrite
    float origin_y = 0.0f;        // px from the vertical origin down to the baseline
};

// Shapes `text` as make_layout does (with fallback) and returns its glyphs
// in logical order, each with its vertical form and metrics.
HRESULT upright_glyphs(const FgFont* font, const Utf16& text, std::vector<UprightGlyph>* out);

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

// Encodes rows produced by `fill_row` to PNG (32bpp straight BGRA) or JPEG
// (24bpp BGR, quality in 0..=1) into an in-memory SHCreateMemStream and copies
// the result directly into the buffer allocated by `alloc`.
FgStatus encode_mem_png(IWICImagingFactory* wic, uint32_t width, uint32_t height,
                        void (*fill_row)(uint32_t y, uint8_t* bgra_out, void* row_ctx),
                        void* row_ctx, FgAllocFn alloc, void* user, size_t* out_len);

FgStatus encode_mem_jpeg(IWICImagingFactory* wic, uint32_t width, uint32_t height, float quality,
                         void (*fill_row)(uint32_t y, uint8_t* bgr_out, void* row_ctx),
                         void* row_ctx, FgAllocFn alloc, void* user, size_t* out_len);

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
