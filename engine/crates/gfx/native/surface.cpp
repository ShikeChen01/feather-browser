// Off-screen surfaces: a WIC bitmap in memory with a Direct2D software render
// target drawing into it.
//
// Direct2D wants drawing bracketed by BeginDraw and EndDraw, and the bitmap
// can only be read between brackets. The surface hides that: the first
// drawing call opens a bracket, and reading, saving or presenting closes it.
// Clips that are still pushed are taken off for the read and put back when
// drawing resumes.

#include "common.h"

#include <algorithm>
#include <cmath>

struct FgSurface {
    FgContext* ctx = nullptr;
    uint32_t width = 0;
    uint32_t height = 0;
    float scale = 1.0f;
    ComPtr<IWICBitmap> bitmap;  // 32-bit premultiplied BGRA
    ComPtr<ID2D1RenderTarget> target;
    ComPtr<ID2D1SolidColorBrush> brush;
    std::vector<D2D1_RECT_F> clips;
    bool drawing = false;
};

namespace {

constexpr float kMaxScale = 64.0f;

bool is_finite(const FgRect& r) {
    return std::isfinite(r.x) && std::isfinite(r.y) && std::isfinite(r.w) && std::isfinite(r.h);
}

bool is_empty(const FgRect& r) { return !(r.w > 0.0f) || !(r.h > 0.0f); }

D2D1_RECT_F to_d2d(const FgRect& r) {
    return D2D1::RectF(r.x, r.y, r.x + std::max(r.w, 0.0f), r.y + std::max(r.h, 0.0f));
}

D2D1_COLOR_F to_d2d(FgColor c) {
    return D2D1::ColorF(c.r / 255.0f, c.g / 255.0f, c.b / 255.0f, c.a / 255.0f);
}

bool same_color(FgColor a, FgColor b) {
    return a.r == b.r && a.g == b.g && a.b == b.b && a.a == b.a;
}

void begin(FgSurface* s) {
    if (s->drawing) return;
    s->target->BeginDraw();
    for (const D2D1_RECT_F& clip : s->clips) {
        s->target->PushAxisAlignedClip(clip, D2D1_ANTIALIAS_MODE_ALIASED);
    }
    s->drawing = true;
}

// Finishes pending drawing so that the bitmap holds the result. Direct2D
// reports the errors of all drawing calls since BeginDraw here.
HRESULT end(FgSurface* s) {
    if (!s->drawing) return S_OK;
    for (size_t i = 0; i < s->clips.size(); ++i) s->target->PopAxisAlignedClip();
    s->drawing = false;
    return s->target->EndDraw();
}

void fill(FgSurface* s, float left, float top, float right, float bottom, FgColor color) {
    if (!(right > left) || !(bottom > top) || color.a == 0) return;
    s->brush->SetColor(to_d2d(color));
    s->target->FillRectangle(D2D1::RectF(left, top, right, bottom), s->brush.Get());
}

// Restores the render target's anti-aliasing mode on scope exit.
struct AliasedScope {
    ID2D1RenderTarget* target;
    D2D1_ANTIALIAS_MODE saved;
    explicit AliasedScope(ID2D1RenderTarget* t) : target(t), saved(t->GetAntialiasMode()) {
        target->SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
    }
    ~AliasedScope() { target->SetAntialiasMode(saved); }
    AliasedScope(const AliasedScope&) = delete;
    AliasedScope& operator=(const AliasedScope&) = delete;
};

float side_width(float width) { return std::isfinite(width) && width > 0.0f ? width : 0.0f; }

// `widths` and `colors` are top, right, bottom, left.
FgStatus draw_border(FgSurface* s, const FgRect& rect, const float* widths,
                     const FgColor* colors) {
    if (is_empty(rect)) return FG_OK;
    float w[4] = {side_width(widths[0]), side_width(widths[1]), side_width(widths[2]),
                  side_width(widths[3])};
    // Opposite sides may not overlap.
    w[0] = std::min(w[0], rect.h);
    w[2] = std::min(w[2], rect.h - w[0]);
    w[3] = std::min(w[3], rect.w);
    w[1] = std::min(w[1], rect.w - w[3]);

    const FgColor* first = nullptr;
    bool uniform = true;
    for (int i = 0; i < 4; ++i) {
        if (w[i] <= 0.0f) continue;
        if (!first) {
            first = &colors[i];
        } else if (!same_color(*first, colors[i])) {
            uniform = false;
        }
    }
    if (!first) return FG_OK;

    const float x0 = rect.x, y0 = rect.y, x1 = rect.x + rect.w, y1 = rect.y + rect.h;
    begin(s);
    if (uniform) {
        // Four rectangles that do not overlap, so a translucent colour is not
        // applied twice at the corners.
        fill(s, x0, y0, x1, y0 + w[0], *first);
        fill(s, x0, y1 - w[2], x1, y1, *first);
        fill(s, x0, y0 + w[0], x0 + w[3], y1 - w[2], *first);
        fill(s, x1 - w[1], y0 + w[0], x1, y1 - w[2], *first);
        return FG_OK;
    }

    // One quadrilateral per side, meeting on the corner diagonals. Aliased, so
    // that every pixel on a diagonal belongs to exactly one side instead of
    // letting the background show through two half-covered edges.
    const D2D1_POINT_2F outer[4] = {{x0, y0}, {x1, y0}, {x1, y1}, {x0, y1}};
    const D2D1_POINT_2F inner[4] = {{x0 + w[3], y0 + w[0]},
                                    {x1 - w[1], y0 + w[0]},
                                    {x1 - w[1], y1 - w[2]},
                                    {x0 + w[3], y1 - w[2]}};
    const AliasedScope aliased(s->target.Get());
    for (int i = 0; i < 4; ++i) {
        if (w[i] <= 0.0f || colors[i].a == 0) continue;
        const int j = (i + 1) % 4;
        ComPtr<ID2D1PathGeometry> path;
        FG_HR(s->ctx->d2d->CreatePathGeometry(&path), FG_ERR_D2D);
        ComPtr<ID2D1GeometrySink> sink;
        FG_HR(path->Open(&sink), FG_ERR_D2D);
        sink->BeginFigure(outer[i], D2D1_FIGURE_BEGIN_FILLED);
        const D2D1_POINT_2F rest[3] = {outer[j], inner[j], inner[i]};
        sink->AddLines(rest, ARRAYSIZE(rest));
        sink->EndFigure(D2D1_FIGURE_END_CLOSED);
        FG_HR(sink->Close(), FG_ERR_D2D);
        s->brush->SetColor(to_d2d(colors[i]));
        s->target->FillGeometry(path.Get(), s->brush.Get());
    }
    return FG_OK;
}

// A read lock on the whole bitmap of a surface whose drawing has ended.
struct Pixels {
    ComPtr<IWICBitmapLock> lock;
    BYTE* data = nullptr;
    UINT stride = 0;
};

FgStatus lock_pixels(FgSurface* s, Pixels* out) {
    FG_HR(end(s), FG_ERR_D2D);
    const WICRect whole{0, 0, static_cast<INT>(s->width), static_cast<INT>(s->height)};
    FG_HR(s->bitmap->Lock(&whole, WICBitmapLockRead, &out->lock), FG_ERR_WIC);
    UINT size = 0;
    FG_HR(out->lock->GetStride(&out->stride), FG_ERR_WIC);
    FG_HR(out->lock->GetDataPointer(&size, &out->data), FG_ERR_WIC);
    if (!out->data || out->stride < s->width * 4) return fg::fail(FG_ERR_WIC, E_UNEXPECTED);
    return FG_OK;
}

FgStatus blit(FgSurface* s, HDC dc, int32_t x, int32_t y) {
    Pixels pixels;
    if (const FgStatus status = lock_pixels(s, &pixels)) return status;
    // The bitmap is what GDI calls a top-down 32-bit DIB, so it goes to the
    // device as it is.
    BITMAPINFO info{};
    info.bmiHeader.biSize = sizeof(info.bmiHeader);
    info.bmiHeader.biWidth = static_cast<LONG>(pixels.stride / 4);
    info.bmiHeader.biHeight = -static_cast<LONG>(s->height);
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = BI_RGB;
    const int lines = SetDIBitsToDevice(dc, x, y, s->width, s->height, 0, 0, 0, s->height,
                                        pixels.data, &info, DIB_RGB_COLORS);
    if (lines <= 0) return fg::fail(FG_ERR_GDI, HRESULT_FROM_WIN32(GetLastError()));
    return FG_OK;
}

}  // namespace

extern "C" FgStatus fg_surface_create(FgContext* ctx, uint32_t width, uint32_t height,
                                      float scale, FgSurface** out) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(out);
        *out = nullptr;
        FG_REQUIRE(ctx);
        FG_ON_THREAD(ctx);
        FG_REQUIRE(width > 0 && height > 0);
        FG_REQUIRE(std::isfinite(scale) && scale > 0.0f && scale <= kMaxScale);
        if (width > FG_MAX_SURFACE_SIDE || height > FG_MAX_SURFACE_SIDE) {
            return fg::fail(FG_ERR_TOO_LARGE, E_INVALIDARG);
        }

        auto s = std::make_unique<FgSurface>();
        s->ctx = ctx;
        s->width = width;
        s->height = height;
        s->scale = scale;
        FG_HR(ctx->wic->CreateBitmap(width, height, GUID_WICPixelFormat32bppPBGRA,
                                     WICBitmapCacheOnLoad, &s->bitmap),
              FG_ERR_WIC);

        // Raising the DPI is how Direct2D is told the scale: coordinates stay
        // in CSS pixels and it multiplies them on the way to the bitmap.
        const D2D1_RENDER_TARGET_PROPERTIES properties = D2D1::RenderTargetProperties(
            D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            D2D1::PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED),
            96.0f * scale, 96.0f * scale);
        FG_HR(ctx->d2d->CreateWicBitmapRenderTarget(s->bitmap.Get(), properties, &s->target),
              FG_ERR_D2D);
        FG_HR(s->target->CreateSolidColorBrush(D2D1::ColorF(0, 0, 0, 1), &s->brush),
              FG_ERR_D2D);
        // Greyscale is right on a surface that may be transparent; ClearType
        // needs to know the colour underneath.
        s->target->SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

        begin(s.get());
        s->target->Clear(D2D1::ColorF(0, 0, 0, 0));
        FG_HR(end(s.get()), FG_ERR_D2D);

        ++ctx->live;
        *out = s.release();
        return FG_OK;
    });
}

extern "C" void fg_surface_destroy(FgSurface* surface) {
    if (!surface) return;
    // Direct2D complains about a target released inside a bracket; whether
    // the last drawing calls worked no longer matters.
    (void)end(surface);
    --surface->ctx->live;
    delete surface;
}

extern "C" FgStatus fg_surface_clear(FgSurface* surface, FgColor color) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface);
        FG_ON_THREAD(surface->ctx);
        begin(surface);
        surface->target->Clear(to_d2d(color));
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_fill_rect(FgSurface* surface, FgRect rect, FgColor color) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite(rect));
        FG_ON_THREAD(surface->ctx);
        begin(surface);
        fill(surface, rect.x, rect.y, rect.x + rect.w, rect.y + rect.h, color);
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_stroke_rect(FgSurface* surface, FgRect rect, float width,
                                           FgColor color) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite(rect) && std::isfinite(width));
        FG_ON_THREAD(surface->ctx);
        const float widths[4] = {width, width, width, width};
        const FgColor colors[4] = {color, color, color, color};
        return draw_border(surface, rect, widths, colors);
    });
}

extern "C" FgStatus fg_surface_draw_border(FgSurface* surface, FgRect rect, const float* widths,
                                           const FgColor* colors) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && widths && colors && is_finite(rect));
        FG_ON_THREAD(surface->ctx);
        return draw_border(surface, rect, widths, colors);
    });
}

extern "C" FgStatus fg_surface_draw_text(FgSurface* surface, const FgFont* font,
                                         const char* utf8, size_t len, float x, float baseline,
                                         FgColor color) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && font && (utf8 || len == 0));
        FG_REQUIRE(std::isfinite(x) && std::isfinite(baseline));
        FG_ON_THREAD(surface->ctx);
        FG_REQUIRE(font->ctx == surface->ctx);
        if (len > fg::kMaxTextBytes) return fg::fail(FG_ERR_TOO_LARGE, E_INVALIDARG);
        if (!font->format || len == 0 || color.a == 0) return FG_OK;

        const fg::Utf16 text(utf8, len, true);
        ComPtr<IDWriteTextLayout> layout;
        FG_HR(fg::make_layout(font, text, &layout), FG_ERR_DWRITE);

        // The layout is positioned by its top-left corner. Its baseline can
        // sit lower than the font's ascent when a fallback font is taller, so
        // ask the layout rather than the font.
        DWRITE_LINE_METRICS line{};
        std::vector<DWRITE_LINE_METRICS> lines;
        UINT32 count = 0;
        HRESULT hr = layout->GetLineMetrics(&line, 1, &count);
        if (hr == E_NOT_SUFFICIENT_BUFFER) {
            lines.resize(count);
            hr = layout->GetLineMetrics(lines.data(), count, &count);
            if (SUCCEEDED(hr) && count > 0) line = lines[0];
        }
        FG_HR(hr, FG_ERR_DWRITE);

        begin(surface);
        surface->brush->SetColor(to_d2d(color));
        surface->target->DrawTextLayout(D2D1::Point2F(x, baseline - line.baseline), layout.Get(),
                                        surface->brush.Get(),
                                        D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT);
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_draw_image(FgSurface* surface, const FgImage* image,
                                          FgRect dest) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && image && is_finite(dest));
        FG_ON_THREAD(surface->ctx);
        FG_REQUIRE(image->ctx == surface->ctx);
        if (is_empty(dest)) return FG_OK;

        const D2D1_BITMAP_PROPERTIES properties = D2D1::BitmapProperties(
            D2D1::PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED));
        ComPtr<ID2D1Bitmap> bitmap;

        // A software target can draw straight from the image's own memory.
        // The bitmap keeps the lock, and with it the pixels, until Direct2D
        // has used them.
        ComPtr<IWICBitmapLock> lock;
        const WICRect whole{0, 0, static_cast<INT>(image->width),
                            static_cast<INT>(image->height)};
        HRESULT hr = image->bitmap->Lock(&whole, WICBitmapLockRead, &lock);
        if (SUCCEEDED(hr)) {
            hr = surface->target->CreateSharedBitmap(__uuidof(IWICBitmapLock), lock.Get(),
                                                     &properties, &bitmap);
        }
        if (FAILED(hr)) {
            // Otherwise let Direct2D take a copy.
            lock.Reset();
            FG_HR(surface->target->CreateBitmapFromWicBitmap(image->bitmap.Get(), &properties,
                                                             &bitmap),
                  FG_ERR_D2D);
        }

        begin(surface);
        surface->target->DrawBitmap(bitmap.Get(), to_d2d(dest), 1.0f,
                                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, nullptr);
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_push_clip(FgSurface* surface, FgRect rect) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite(rect));
        FG_ON_THREAD(surface->ctx);
        const D2D1_RECT_F clip = to_d2d(rect);
        surface->clips.push_back(clip);
        if (surface->drawing) {
            surface->target->PushAxisAlignedClip(clip, D2D1_ANTIALIAS_MODE_ALIASED);
        }
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_pop_clip(FgSurface* surface) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface);
        FG_ON_THREAD(surface->ctx);
        if (surface->clips.empty()) {
            return fg::fail(FG_ERR_CLIP_STACK, D2DERR_POP_CALL_DID_NOT_MATCH_PUSH);
        }
        surface->clips.pop_back();
        if (surface->drawing) surface->target->PopAxisAlignedClip();
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_read_rgba(FgSurface* surface, uint8_t* out, size_t out_len) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && out);
        FG_ON_THREAD(surface->ctx);
        FG_REQUIRE(out_len == size_t{surface->width} * surface->height * 4);
        FG_HR(end(surface), FG_ERR_D2D);
        FG_HR(fg::read_rgba(surface->bitmap.Get(), surface->width, surface->height, out),
              FG_ERR_WIC);
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_save_png(FgSurface* surface, const uint16_t* path) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && path);
        FG_ON_THREAD(surface->ctx);
        Pixels pixels;
        if (const FgStatus status = lock_pixels(surface, &pixels)) return status;
        IWICImagingFactory* wic = surface->ctx->wic.Get();

        ComPtr<IWICStream> stream;
        FG_HR(wic->CreateStream(&stream), FG_ERR_WIC);
        FG_HR(stream->InitializeFromFilename(reinterpret_cast<const wchar_t*>(path),
                                             GENERIC_WRITE),
              FG_ERR_IO);
        ComPtr<IWICBitmapEncoder> encoder;
        FG_HR(wic->CreateEncoder(GUID_ContainerFormatPng, nullptr, &encoder), FG_ERR_WIC);
        FG_HR(encoder->Initialize(stream.Get(), WICBitmapEncoderNoCache), FG_ERR_IO);
        ComPtr<IWICBitmapFrameEncode> frame;
        FG_HR(encoder->CreateNewFrame(&frame, nullptr), FG_ERR_WIC);
        FG_HR(frame->Initialize(nullptr), FG_ERR_WIC);
        FG_HR(frame->SetSize(surface->width, surface->height), FG_ERR_WIC);
        WICPixelFormatGUID format = GUID_WICPixelFormat32bppBGRA;
        FG_HR(frame->SetPixelFormat(&format), FG_ERR_WIC);
        if (!IsEqualGUID(format, GUID_WICPixelFormat32bppBGRA)) {
            return fg::fail(FG_ERR_WIC, WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT);
        }

        // PNG stores straight alpha. Convert and hand over a strip of rows at
        // a time (about a megabyte) rather than a second copy of the surface.
        const uint32_t row_bytes = surface->width * 4;
        const uint32_t strip_rows = std::clamp((1u << 20) / row_bytes, 1u, surface->height);
        std::vector<uint8_t> strip(size_t{row_bytes} * strip_rows);
        for (uint32_t y = 0; y < surface->height; y += strip_rows) {
            const uint32_t rows = std::min(strip_rows, surface->height - y);
            for (uint32_t row = 0; row < rows; ++row) {
                fg::unpremultiply_row(pixels.data + size_t{y + row} * pixels.stride,
                                      strip.data() + size_t{row} * row_bytes, surface->width,
                                      false);
            }
            FG_HR(frame->WritePixels(rows, row_bytes, rows * row_bytes, strip.data()), FG_ERR_IO);
        }
        FG_HR(frame->Commit(), FG_ERR_IO);
        FG_HR(encoder->Commit(), FG_ERR_IO);
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_present(FgSurface* surface, void* hwnd, int32_t x, int32_t y) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface);
        FG_ON_THREAD(surface->ctx);
        const HWND window = static_cast<HWND>(hwnd);
        FG_REQUIRE(window && IsWindow(window));
        const HDC dc = GetDC(window);
        if (!dc) return fg::fail(FG_ERR_GDI, E_FAIL);
        const FgStatus status = blit(surface, dc, x, y);
        ReleaseDC(window, dc);
        return status;
    });
}

extern "C" FgStatus fg_surface_blit_dc(FgSurface* surface, void* hdc, int32_t x, int32_t y) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface);
        FG_ON_THREAD(surface->ctx);
        const HDC dc = static_cast<HDC>(hdc);
        FG_REQUIRE(dc && GetObjectType(dc) != 0);
        return blit(surface, dc, x, y);
    });
}
