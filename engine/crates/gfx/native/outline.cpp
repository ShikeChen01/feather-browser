// Shaped runs and glyph outlines, for callers that rasterise text themselves.
//
// The run is laid out with the same IDWriteTextLayout that measuring and
// drawing use (make_layout), so it is shaped, falls back and reorders the
// same way. Spacing, OpenType features, width and direction are set on the
// layout. The layout is then "drawn" into a text renderer of our own, which
// asks each glyph run's font face for its outline (GetGlyphRunOutline) and
// collects the figures as path commands, offset to the run's position.

#include "common.h"

#include <algorithm>
#include <cmath>

struct FgTextRun {
    float width = 0.0f;
    bool has_ink = false;
    bool truncated = false;
    float ink_left = 0.0f, ink_top = 0.0f, ink_right = 0.0f, ink_bottom = 0.0f;
    std::vector<uint8_t> verbs;
    std::vector<float> coords;
};

namespace {

// Collects outline figures into a run: verbs and coordinates when `keep` is
// set, and the exact bounds of the ink always. DirectWrite calls it with no
// way to report a failure, so a failure is remembered and returned after.
class OutlineSink final : public ID2D1SimplifiedGeometrySink {
public:
    OutlineSink(FgTextRun* run, bool keep) : run_(run), keep_(keep) {}

    float origin_x = 0.0f;
    float origin_y = 0.0f;
    HRESULT status = S_OK;

    STDMETHOD(QueryInterface)(REFIID iid, void** out) override {
        if (!out) return E_POINTER;
        if (iid == __uuidof(IUnknown) || iid == __uuidof(ID2D1SimplifiedGeometrySink)) {
            *out = static_cast<ID2D1SimplifiedGeometrySink*>(this);
            return S_OK;
        }
        *out = nullptr;
        return E_NOINTERFACE;
    }
    // Lives on the stack for one call; DirectWrite does not keep it.
    STDMETHOD_(ULONG, AddRef)() override { return 1; }
    STDMETHOD_(ULONG, Release)() override { return 1; }

    STDMETHOD_(void, SetFillMode)(D2D1_FILL_MODE) override {}
    STDMETHOD_(void, SetSegmentFlags)(D2D1_PATH_SEGMENT) override {}

    STDMETHOD_(void, BeginFigure)(D2D1_POINT_2F start, D2D1_FIGURE_BEGIN) override {
        const float x = start.x + origin_x;
        const float y = start.y + origin_y;
        include(x, y);
        cur_x_ = x;
        cur_y_ = y;
        emit(FG_PATH_MOVE, {x, y});
    }

    STDMETHOD_(void, AddLines)(const D2D1_POINT_2F* points, UINT32 count) override {
        for (UINT32 i = 0; points && i < count; ++i) {
            const float x = points[i].x + origin_x;
            const float y = points[i].y + origin_y;
            include(x, y);
            cur_x_ = x;
            cur_y_ = y;
            emit(FG_PATH_LINE, {x, y});
        }
    }

    STDMETHOD_(void, AddBeziers)(const D2D1_BEZIER_SEGMENT* beziers, UINT32 count) override {
        for (UINT32 i = 0; beziers && i < count; ++i) {
            const D2D1_BEZIER_SEGMENT& b = beziers[i];
            const float c[6] = {b.point1.x + origin_x, b.point1.y + origin_y,
                                b.point2.x + origin_x, b.point2.y + origin_y,
                                b.point3.x + origin_x, b.point3.y + origin_y};
            include_cubic(c);
            cur_x_ = c[4];
            cur_y_ = c[5];
            emit(FG_PATH_CUBIC, {c[0], c[1], c[2], c[3], c[4], c[5]});
        }
    }

    STDMETHOD_(void, EndFigure)(D2D1_FIGURE_END end) override {
        if (end == D2D1_FIGURE_END_CLOSED) emit(FG_PATH_CLOSE, {});
    }

    STDMETHOD(Close)() override { return S_OK; }

private:
    void include(float x, float y) {
        if (!std::isfinite(x) || !std::isfinite(y)) return;
        if (!run_->has_ink) {
            run_->has_ink = true;
            run_->ink_left = run_->ink_right = x;
            run_->ink_top = run_->ink_bottom = y;
            return;
        }
        run_->ink_left = std::min(run_->ink_left, x);
        run_->ink_right = std::max(run_->ink_right, x);
        run_->ink_top = std::min(run_->ink_top, y);
        run_->ink_bottom = std::max(run_->ink_bottom, y);
    }

    // The end point and every extremum of the curve from the current point.
    void include_cubic(const float* c) {
        include(c[4], c[5]);
        for (int axis = 0; axis < 2; ++axis) {
            const double p0 = axis ? cur_y_ : cur_x_;
            const double p1 = c[axis], p2 = c[2 + axis], p3 = c[4 + axis];
            // B'(t) / 3 = a t^2 + b t + k
            const double a = -p0 + 3.0 * p1 - 3.0 * p2 + p3;
            const double b = 2.0 * (p0 - 2.0 * p1 + p2);
            const double k = p1 - p0;
            double roots[2];
            int n = 0;
            if (std::abs(a) < 1e-12) {
                if (std::abs(b) > 1e-12) roots[n++] = -k / b;
            } else {
                const double disc = b * b - 4.0 * a * k;
                if (disc >= 0.0) {
                    const double sq = std::sqrt(disc);
                    roots[n++] = (-b + sq) / (2.0 * a);
                    roots[n++] = (-b - sq) / (2.0 * a);
                }
            }
            for (int i = 0; i < n; ++i) {
                const double t = roots[i];
                if (!(t > 0.0 && t < 1.0)) continue;
                const double u = 1.0 - t;
                const double x0 = cur_x_, y0 = cur_y_;
                const double x = u * u * u * x0 + 3.0 * u * u * t * c[0] + 3.0 * u * t * t * c[2] +
                                 t * t * t * c[4];
                const double y = u * u * u * y0 + 3.0 * u * u * t * c[1] + 3.0 * u * t * t * c[3] +
                                 t * t * t * c[5];
                include(static_cast<float>(x), static_cast<float>(y));
            }
        }
    }

    void emit(uint8_t verb, std::initializer_list<float> coords) {
        if (!keep_ || run_->truncated || FAILED(status)) return;
        if (run_->verbs.size() >= FG_MAX_OUTLINE_VERBS) {
            run_->truncated = true;
            return;
        }
        try {
            run_->verbs.push_back(verb);
            run_->coords.insert(run_->coords.end(), coords.begin(), coords.end());
        } catch (...) {
            status = E_OUTOFMEMORY;
        }
    }

    FgTextRun* run_;
    bool keep_;
    float cur_x_ = 0.0f;
    float cur_y_ = 0.0f;
};

// Receives the glyph runs of a layout and turns each into outlines.
class OutlineRenderer final : public IDWriteTextRenderer {
public:
    OutlineRenderer(OutlineSink* sink, float baseline) : sink_(sink), baseline_(baseline) {}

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

    STDMETHOD(DrawGlyphRun)(void*, FLOAT x, FLOAT y, DWRITE_MEASURING_MODE,
                            const DWRITE_GLYPH_RUN* run, const DWRITE_GLYPH_RUN_DESCRIPTION*,
                            IUnknown*) override {
        if (!run || !run->fontFace || run->glyphCount == 0 || !run->glyphIndices) return S_OK;
        if (FAILED(sink_->status)) return sink_->status;
        sink_->origin_x = x;
        sink_->origin_y = y - baseline_;
        const HRESULT hr = run->fontFace->GetGlyphRunOutline(
            run->fontEmSize, run->glyphIndices, run->glyphAdvances, run->glyphOffsets,
            run->glyphCount, run->isSideways, (run->bidiLevel & 1) != 0, sink_);
        if (FAILED(hr)) return hr;
        return sink_->status;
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
    OutlineSink* sink_;
    float baseline_;
};

// CSS word-separator characters that fit in one UTF-16 unit.
bool is_word_separator(wchar_t unit) { return unit == 0x0020 || unit == 0x00A0 || unit == 0x1361; }

}  // namespace

extern "C" FgStatus fg_font_shape_run(const FgFont* font, const char* utf8, size_t len,
                                      const FgRunOptions* options, uint8_t want_outline,
                                      FgTextRun** out) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(out);
        *out = nullptr;
        FG_REQUIRE(font && options && (utf8 || len == 0));
        FG_REQUIRE(options->feature_count == 0 || options->features);
        FG_REQUIRE(options->feature_count <= FG_MAX_RUN_FEATURES);
        FG_REQUIRE(std::isfinite(options->letter_spacing) && std::isfinite(options->word_spacing));
        FG_REQUIRE(options->stretch <= 9);
        FG_ON_THREAD(font->ctx);
        if (len > fg::kMaxTextBytes) return fg::fail(FG_ERR_TOO_LARGE, E_INVALIDARG);

        auto run = std::make_unique<FgTextRun>();
        const fg::Utf16 text(utf8, len, true);
        if (font->format && text.size() > 0) {
            ComPtr<IDWriteTextLayout> layout;
            FG_HR(fg::make_layout(font, text, &layout), FG_ERR_DWRITE);
            const DWRITE_TEXT_RANGE all{0, text.size()};
            FG_HR(layout->SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP), FG_ERR_DWRITE);
            if (options->right_to_left) {
                FG_HR(layout->SetReadingDirection(DWRITE_READING_DIRECTION_RIGHT_TO_LEFT),
                      FG_ERR_DWRITE);
            }
            if (options->stretch != 0 && options->stretch != DWRITE_FONT_STRETCH_NORMAL) {
                FG_HR(layout->SetFontStretch(static_cast<DWRITE_FONT_STRETCH>(options->stretch),
                                             all),
                      FG_ERR_DWRITE);
            }
            if (options->feature_count > 0) {
                ComPtr<IDWriteTypography> typography;
                FG_HR(font->ctx->dwrite->CreateTypography(&typography), FG_ERR_DWRITE);
                for (size_t i = 0; i < options->feature_count; ++i) {
                    const DWRITE_FONT_FEATURE feature{
                        static_cast<DWRITE_FONT_FEATURE_TAG>(options->features[i].tag),
                        options->features[i].value};
                    FG_HR(typography->AddFontFeature(feature), FG_ERR_DWRITE);
                }
                FG_HR(layout->SetTypography(typography.Get(), all), FG_ERR_DWRITE);
            }
            const float letter = options->letter_spacing;
            const float word = options->word_spacing;
            if (letter != 0.0f || word != 0.0f) {
                ComPtr<IDWriteTextLayout1> spaced;
                FG_HR(layout.As(&spaced), FG_ERR_DWRITE);
                if (letter != 0.0f) {
                    FG_HR(spaced->SetCharacterSpacing(0.0f, letter, 0.0f, all), FG_ERR_DWRITE);
                }
                if (word != 0.0f) {
                    for (UINT32 i = 0; i < text.size(); ++i) {
                        if (!is_word_separator(text.data()[i])) continue;
                        const DWRITE_TEXT_RANGE one{i, 1};
                        FG_HR(spaced->SetCharacterSpacing(0.0f, letter + word, 0.0f, one),
                              FG_ERR_DWRITE);
                    }
                }
            }

            // The width as fg_font_measure adds it up: cluster by cluster in
            // double, which a long run's float total drifts from.
            DWRITE_CLUSTER_METRICS few[256];
            std::vector<DWRITE_CLUSTER_METRICS> many;
            const DWRITE_CLUSTER_METRICS* clusters = few;
            UINT32 cluster_count = 0;
            HRESULT hr = layout->GetClusterMetrics(few, ARRAYSIZE(few), &cluster_count);
            if (hr == E_NOT_SUFFICIENT_BUFFER) {
                many.resize(cluster_count);
                clusters = many.data();
                hr = layout->GetClusterMetrics(many.data(), cluster_count, &cluster_count);
            }
            FG_HR(hr, FG_ERR_DWRITE);
            double total = 0.0;
            for (UINT32 i = 0; i < cluster_count; ++i) total += clusters[i].width;
            const float width = static_cast<float>(std::max(0.0, total));
            run->width = width;
            // A box exactly as wide as the run puts it at 0 .. width in either
            // direction, with small coordinates (the layout was made a
            // million pixels wide, where a float has 1/16 px steps).
            FG_HR(layout->SetMaxWidth(width), FG_ERR_DWRITE);

            DWRITE_LINE_METRICS line{};
            std::vector<DWRITE_LINE_METRICS> lines;
            UINT32 count = 0;
            hr = layout->GetLineMetrics(&line, 1, &count);
            if (hr == E_NOT_SUFFICIENT_BUFFER) {
                lines.resize(count);
                hr = layout->GetLineMetrics(lines.data(), count, &count);
                if (SUCCEEDED(hr) && count > 0) line = lines[0];
            }
            FG_HR(hr, FG_ERR_DWRITE);

            OutlineSink sink(run.get(), want_outline != 0);
            OutlineRenderer renderer(&sink, line.baseline);
            hr = layout->Draw(nullptr, &renderer, 0.0f, 0.0f);
            if (FAILED(sink.status)) return fg::fail_hr(sink.status, FG_ERR_DWRITE);
            FG_HR(hr, FG_ERR_DWRITE);
        }
        *out = run.release();
        return FG_OK;
    });
}

extern "C" FgStatus fg_text_run_info(const FgTextRun* run, FgTextRunInfo* out) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(run && out);
        out->width = run->width;
        out->has_ink = run->has_ink ? 1 : 0;
        out->truncated = run->truncated ? 1 : 0;
        out->ink_left = run->ink_left;
        out->ink_top = run->ink_top;
        out->ink_right = run->ink_right;
        out->ink_bottom = run->ink_bottom;
        out->verbs = run->verbs.data();
        out->verb_count = run->verbs.size();
        out->coords = run->coords.data();
        out->coord_count = run->coords.size();
        return FG_OK;
    });
}

extern "C" void fg_text_run_destroy(FgTextRun* run) { delete run; }
