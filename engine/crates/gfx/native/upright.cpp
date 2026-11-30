// Upright text in vertical writing modes.
//
// A run is shaped with the same IDWriteTextLayout as horizontal text (so it
// falls back the same way), and its glyph runs are collected by a text
// renderer of our own. Each glyph is then swapped for its vertical form
// when its face has one (IDWriteFontFace1::GetVerticalGlyphVariants, the
// 'vert' and 'vrt2' features), and given its vertical metrics: the advance
// height and vertical origin from the face's vmtx and VORG tables, which
// DirectWrite synthesizes from the ascent and descent when a face has none.

#include "common.h"

#include <algorithm>
#include <cmath>

namespace {

constexpr uint32_t kVmtx = DWRITE_MAKE_OPENTYPE_TAG('v', 'm', 't', 'x');

class GlyphCollector final : public IDWriteTextRenderer {
public:
    GlyphCollector(const std::vector<uint32_t>* char_of_unit, std::vector<fg::UprightGlyph>* out)
        : char_of_unit_(char_of_unit), out_(out) {}

    HRESULT status = S_OK;

    STDMETHOD(QueryInterface)(REFIID iid, void** out) override {
        if (!out) return E_POINTER;
        if (iid == __uuidof(IUnknown) || iid == __uuidof(IDWritePixelSnapping) ||
            iid == __uuidof(IDWriteTextRenderer)) {
            *out = static_cast<IDWriteTextRenderer*>(this);
            return S_OK;
        }
        *out = nullptr;
        return E_NOINTERFACE;
    }
    // Lives on the stack for one call; DirectWrite does not keep it.
    STDMETHOD_(ULONG, AddRef)() override { return 1; }
    STDMETHOD_(ULONG, Release)() override { return 1; }

    STDMETHOD(IsPixelSnappingDisabled)(void*, BOOL* out) override {
        if (!out) return E_POINTER;
        *out = TRUE;
        return S_OK;
    }
    STDMETHOD(GetCurrentTransform)(void*, DWRITE_MATRIX* out) override {
        if (!out) return E_POINTER;
        *out = DWRITE_MATRIX{1.0f, 0.0f, 0.0f, 1.0f, 0.0f, 0.0f};
        return S_OK;
    }
    STDMETHOD(GetPixelsPerDip)(void*, FLOAT* out) override {
        if (!out) return E_POINTER;
        *out = 1.0f;
        return S_OK;
    }

    STDMETHOD(DrawGlyphRun)(void*, FLOAT, FLOAT, DWRITE_MEASURING_MODE,
                            const DWRITE_GLYPH_RUN* run, const DWRITE_GLYPH_RUN_DESCRIPTION* desc,
                            IUnknown*) override {
        if (!run || !run->fontFace || run->glyphCount == 0 || !run->glyphIndices) return S_OK;
        if (FAILED(status)) return status;
        try {
            ComPtr<IDWriteFontFace> face = run->fontFace;
            ComPtr<IDWriteFontFace1> face1;
            (void)face.As(&face1);
            const bool variants = face1 && face1->HasVerticalGlyphVariants();
            bool vmtx = false;
            {
                const void* data = nullptr;
                UINT32 size = 0;
                void* context = nullptr;
                BOOL exists = FALSE;
                if (SUCCEEDED(face->TryGetFontTable(kVmtx, &data, &size, &context, &exists))) {
                    vmtx = exists != FALSE;
                    if (context) face->ReleaseFontTable(context);
                }
            }
            DWRITE_FONT_METRICS metrics{};
            face->GetMetrics(&metrics);
            const float units = std::max<float>(metrics.designUnitsPerEm, 1.0f);
            const float scale = run->fontEmSize / units;

            // The first UTF-16 unit of the cluster each glyph belongs to.
            const bool mapped = desc && desc->clusterMap && desc->stringLength > 0;
            const UINT32 length = mapped ? desc->stringLength : 0;
            UINT32 unit = 0;
            for (UINT32 g = 0; g < run->glyphCount; ++g) {
                UINT32 first = 0;
                if (mapped) {
                    while (unit + 1 < length && desc->clusterMap[unit + 1] <= g) ++unit;
                    first = unit;
                    while (first > 0 && desc->clusterMap[first - 1] == desc->clusterMap[unit]) {
                        --first;
                    }
                }
                const UINT32 position = (desc ? desc->textPosition : 0) + first;
                fg::UprightGlyph glyph;
                glyph.face = face;
                glyph.em = run->fontEmSize;
                glyph.glyph = run->glyphIndices[g];
                if (variants) {
                    UINT16 vertical = glyph.glyph;
                    if (SUCCEEDED(face1->GetVerticalGlyphVariants(1, &glyph.glyph, &vertical)) &&
                        vertical != glyph.glyph) {
                        glyph.glyph = vertical;
                        glyph.vertical = true;
                    }
                }
                glyph.vertical = glyph.vertical || vmtx;
                DWRITE_GLYPH_METRICS gm{};
                if (SUCCEEDED(face->GetDesignGlyphMetrics(&glyph.glyph, 1, &gm, TRUE))) {
                    glyph.advance_width = static_cast<float>(gm.advanceWidth) * scale;
                    glyph.advance_height = static_cast<float>(gm.advanceHeight) * scale;
                    glyph.origin_y = static_cast<float>(gm.verticalOriginY) * scale;
                }
                glyph.cell = position < char_of_unit_->size() ? (*char_of_unit_)[position] : 0;
                out_->push_back(std::move(glyph));
            }
        } catch (...) {
            status = E_OUTOFMEMORY;
        }
        return status;
    }

    STDMETHOD(DrawUnderline)(void*, FLOAT, FLOAT, const DWRITE_UNDERLINE*, IUnknown*) override {
        return S_OK;
    }
    STDMETHOD(DrawStrikethrough)(void*, FLOAT, FLOAT, const DWRITE_STRIKETHROUGH*,
                                 IUnknown*) override {
        return S_OK;
    }
    STDMETHOD(DrawInlineObject)(void*, FLOAT, FLOAT, IDWriteInlineObject*, BOOL, BOOL,
                                IUnknown*) override {
        return S_OK;
    }

private:
    const std::vector<uint32_t>* char_of_unit_;
    std::vector<fg::UprightGlyph>* out_;
};

}  // namespace

namespace fg {

HRESULT upright_glyphs(const FgFont* font, const Utf16& text, std::vector<UprightGlyph>* out) {
    out->clear();
    if (!font->format || text.size() == 0) return S_OK;
    std::vector<uint32_t> char_of_unit(text.size(), 0);
    uint32_t chars = 0;
    for (uint32_t i = 0; i < text.size(); ++i) {
        if (i > 0 && !is_low_surrogate(text.data()[i])) ++chars;
        char_of_unit[i] = chars;
    }
    ComPtr<IDWriteTextLayout> layout;
    HRESULT hr = make_layout(font, text, &layout);
    if (FAILED(hr)) return hr;
    GlyphCollector collector(&char_of_unit, out);
    hr = layout->Draw(nullptr, &collector, 0.0f, 0.0f);
    if (FAILED(collector.status)) return collector.status;
    if (FAILED(hr)) return hr;
    // Glyph runs come in visual order; upright text stands in logical order.
    std::stable_sort(out->begin(), out->end(),
                     [](const UprightGlyph& a, const UprightGlyph& b) { return a.cell < b.cell; });
    return S_OK;
}

}  // namespace fg

extern "C" FgStatus fg_font_upright_advances(const FgFont* font, const char* utf8, size_t len,
                                             float* advances, size_t cap, size_t* out_count) {
    return fg::guarded([&]() -> FgStatus {
        if (out_count) *out_count = 0;
        FG_REQUIRE(font && (utf8 || len == 0) && (advances || cap == 0));
        FG_ON_THREAD(font->ctx);
        if (len > fg::kMaxTextBytes) return fg::fail(FG_ERR_TOO_LARGE, E_INVALIDARG);
        const fg::Utf16 text(utf8, len, true);
        std::vector<fg::UprightGlyph> glyphs;
        FG_HR(fg::upright_glyphs(font, text, &glyphs), FG_ERR_DWRITE);
        const size_t count = text.chars();
        for (size_t i = 0; i < std::min(count, cap); ++i) advances[i] = 0.0f;
        // Each character takes the advance of the first glyph of its cluster.
        uint32_t last = UINT32_MAX;
        for (const fg::UprightGlyph& glyph : glyphs) {
            if (glyph.cell == last) continue;
            last = glyph.cell;
            if (glyph.cell < cap && std::isfinite(glyph.advance_height)) {
                advances[glyph.cell] = std::max(0.0f, glyph.advance_height);
            }
        }
        if (out_count) *out_count = count;
        return FG_OK;
    });
}
