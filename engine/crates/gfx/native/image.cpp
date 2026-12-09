// Images: decoding through the Windows Imaging Component, and the pixel
// format conversions shared with surfaces.
//
// An image is kept as one WIC bitmap of premultiplied BGRA, the format
// Direct2D draws from without converting.

#include "common.h"

#include <shlwapi.h>

#include <algorithm>
#include <climits>
#include <cmath>

namespace {

// Decoding fails either because nothing can read the format or because the
// data is broken. Callers want to tell the two apart.
FgStatus decode_failure(HRESULT hr) {
    switch (hr) {
        case E_OUTOFMEMORY:
            return fg::fail(FG_ERR_OUT_OF_MEMORY, hr);
        case WINCODEC_ERR_COMPONENTNOTFOUND:
        case WINCODEC_ERR_UNKNOWNIMAGEFORMAT:
        case WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT:
        case WINCODEC_ERR_UNSUPPORTEDVERSION:
            return fg::fail(FG_ERR_UNSUPPORTED_IMAGE, hr);
        default:
            return fg::fail(FG_ERR_BAD_IMAGE, hr);
    }
}

#define FG_DECODE(expr)                                          \
    do {                                                         \
        const HRESULT fg_hr_ = (expr);                           \
        if (FAILED(fg_hr_)) return decode_failure(fg_hr_);       \
    } while (0)

bool too_large(uint32_t width, uint32_t height) {
    return uint64_t{width} * height > FG_MAX_IMAGE_PIXELS;
}

// round(value * 255 / alpha), for 0 < alpha < 255
uint8_t unpremultiply(uint32_t value, uint32_t alpha) {
    const uint32_t straight = (value * 255 + alpha / 2) / alpha;
    return static_cast<uint8_t>(straight > 255 ? 255 : straight);
}

// Write access to all of a new bitmap's pixels.
struct Target {
    ComPtr<IWICBitmapLock> lock;
    BYTE* data = nullptr;
    UINT stride = 0;
    UINT size = 0;
};

FgStatus create_bitmap(FgContext* ctx, uint32_t width, uint32_t height, IWICBitmap** bitmap,
                       Target* target) {
    FG_HR(ctx->wic->CreateBitmap(width, height, GUID_WICPixelFormat32bppPBGRA,
                                 WICBitmapCacheOnLoad, bitmap),
          FG_ERR_WIC);
    const WICRect whole{0, 0, static_cast<INT>(width), static_cast<INT>(height)};
    FG_HR((*bitmap)->Lock(&whole, WICBitmapLockWrite, &target->lock), FG_ERR_WIC);
    FG_HR(target->lock->GetStride(&target->stride), FG_ERR_WIC);
    FG_HR(target->lock->GetDataPointer(&target->size, &target->data), FG_ERR_WIC);
    if (!target->data || target->stride < width * 4 ||
        target->size < uint64_t{target->stride} * (height - 1) + uint64_t{width} * 4) {
        return fg::fail(FG_ERR_WIC, E_UNEXPECTED);
    }
    return FG_OK;
}

}  // namespace

namespace fg {

void unpremultiply_row(const uint8_t* pbgra, uint8_t* out, uint32_t width, bool as_rgba) {
    const int red = as_rgba ? 0 : 2;
    const int blue = as_rgba ? 2 : 0;
    for (uint32_t x = 0; x < width; ++x, pbgra += 4, out += 4) {
        const uint32_t alpha = pbgra[3];
        if (alpha == 255) {
            out[blue] = pbgra[0];
            out[1] = pbgra[1];
            out[red] = pbgra[2];
        } else if (alpha == 0) {
            out[0] = out[1] = out[2] = 0;
        } else {
            out[blue] = unpremultiply(pbgra[0], alpha);
            out[1] = unpremultiply(pbgra[1], alpha);
            out[red] = unpremultiply(pbgra[2], alpha);
        }
        out[3] = pbgra[3];
    }
}

HRESULT read_rgba(IWICBitmap* bitmap, uint32_t width, uint32_t height, uint8_t* out) {
    ComPtr<IWICBitmapLock> lock;
    const WICRect whole{0, 0, static_cast<INT>(width), static_cast<INT>(height)};
    HRESULT hr = bitmap->Lock(&whole, WICBitmapLockRead, &lock);
    if (FAILED(hr)) return hr;
    UINT stride = 0, size = 0;
    BYTE* data = nullptr;
    hr = lock->GetStride(&stride);
    if (FAILED(hr)) return hr;
    hr = lock->GetDataPointer(&size, &data);
    if (FAILED(hr)) return hr;
    if (!data || stride < width * 4) return E_UNEXPECTED;
    for (uint32_t y = 0; y < height; ++y) {
        unpremultiply_row(data + size_t{y} * stride, out + size_t{y} * width * 4, width, true);
    }
    return S_OK;
}

namespace {

constexpr uint64_t kMaxEncodedBytes = uint64_t{256} << 20;

FgStatus read_stream_to_sink(IStream* stream, FgAllocFn alloc, void* user, size_t* out_len) {
    STATSTG stat{};
    FG_HR(stream->Stat(&stat, STATFLAG_NONAME), FG_ERR_WIC);
    const uint64_t total64 = stat.cbSize.QuadPart;
    if (total64 > kMaxEncodedBytes || total64 > static_cast<uint64_t>(SIZE_MAX)) {
        return fg::fail(FG_ERR_TOO_LARGE, E_INVALIDARG);
    }
    const size_t total = static_cast<size_t>(total64);
    if (total == 0) {
        *out_len = 0;
        return FG_OK;
    }
    LARGE_INTEGER zero{};
    FG_HR(stream->Seek(zero, STREAM_SEEK_SET, nullptr), FG_ERR_WIC);
    uint8_t* dst = alloc(user, total);
    if (!dst) {
        return fg::fail(FG_ERR_OUT_OF_MEMORY, E_OUTOFMEMORY);
    }
    size_t done = 0;
    while (done < total) {
        const ULONG want = static_cast<ULONG>(std::min<size_t>(total - done, size_t{1} << 24));
        ULONG got = 0;
        FG_HR(stream->Read(dst + done, want, &got), FG_ERR_WIC);
        if (got == 0) break;
        done += got;
    }
    if (done != total) {
        return fg::fail(FG_ERR_WIC, E_UNEXPECTED);
    }
    *out_len = done;
    return FG_OK;
}

}  // namespace

FgStatus encode_mem_png(IWICImagingFactory* wic, uint32_t width, uint32_t height,
                        void (*fill_row)(uint32_t y, uint8_t* bgra_out, void* row_ctx),
                        void* row_ctx, FgAllocFn alloc, void* user, size_t* out_len) {
    ComPtr<IStream> stream;
    stream.Attach(SHCreateMemStream(nullptr, 0));
    if (!stream) return fg::fail(FG_ERR_OUT_OF_MEMORY, E_OUTOFMEMORY);

    ComPtr<IWICBitmapEncoder> encoder;
    FG_HR(wic->CreateEncoder(GUID_ContainerFormatPng, nullptr, &encoder), FG_ERR_WIC);
    FG_HR(encoder->Initialize(stream.Get(), WICBitmapEncoderNoCache), FG_ERR_WIC);
    ComPtr<IWICBitmapFrameEncode> frame;
    FG_HR(encoder->CreateNewFrame(&frame, nullptr), FG_ERR_WIC);
    FG_HR(frame->Initialize(nullptr), FG_ERR_WIC);
    FG_HR(frame->SetSize(width, height), FG_ERR_WIC);
    WICPixelFormatGUID format = GUID_WICPixelFormat32bppBGRA;
    FG_HR(frame->SetPixelFormat(&format), FG_ERR_WIC);
    if (!IsEqualGUID(format, GUID_WICPixelFormat32bppBGRA)) {
        return fg::fail(FG_ERR_WIC, WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT);
    }

    const uint32_t row_bytes = width * 4u;
    const uint32_t strip_rows = std::clamp((1u << 20) / row_bytes, 1u, height);
    std::vector<uint8_t> strip(size_t{row_bytes} * strip_rows);
    for (uint32_t y = 0; y < height; y += strip_rows) {
        const uint32_t rows = std::min(strip_rows, height - y);
        for (uint32_t row = 0; row < rows; ++row) {
            fill_row(y + row, strip.data() + size_t{row} * row_bytes, row_ctx);
        }
        FG_HR(frame->WritePixels(rows, row_bytes, rows * row_bytes, strip.data()), FG_ERR_WIC);
    }
    FG_HR(frame->Commit(), FG_ERR_WIC);
    FG_HR(encoder->Commit(), FG_ERR_WIC);
    return read_stream_to_sink(stream.Get(), alloc, user, out_len);
}

FgStatus encode_mem_jpeg(IWICImagingFactory* wic, uint32_t width, uint32_t height, float quality,
                         void (*fill_row)(uint32_t y, uint8_t* bgr_out, void* row_ctx),
                         void* row_ctx, FgAllocFn alloc, void* user, size_t* out_len) {
    ComPtr<IStream> stream;
    stream.Attach(SHCreateMemStream(nullptr, 0));
    if (!stream) return fg::fail(FG_ERR_OUT_OF_MEMORY, E_OUTOFMEMORY);

    ComPtr<IWICBitmapEncoder> encoder;
    FG_HR(wic->CreateEncoder(GUID_ContainerFormatJpeg, nullptr, &encoder), FG_ERR_WIC);
    FG_HR(encoder->Initialize(stream.Get(), WICBitmapEncoderNoCache), FG_ERR_WIC);
    ComPtr<IWICBitmapFrameEncode> frame;
    ComPtr<IPropertyBag2> props;
    FG_HR(encoder->CreateNewFrame(&frame, &props), FG_ERR_WIC);
    if (props) {
        wchar_t prop_name[] = L"ImageQuality";
        PROPBAG2 option{};
        option.pstrName = prop_name;
        VARIANT value{};
        value.vt = VT_R4;
        value.fltVal = std::clamp(quality, 0.0f, 1.0f);
        FG_HR(props->Write(1, &option, &value), FG_ERR_WIC);
    }
    FG_HR(frame->Initialize(props.Get()), FG_ERR_WIC);
    FG_HR(frame->SetSize(width, height), FG_ERR_WIC);
    WICPixelFormatGUID format = GUID_WICPixelFormat24bppBGR;
    FG_HR(frame->SetPixelFormat(&format), FG_ERR_WIC);
    if (!IsEqualGUID(format, GUID_WICPixelFormat24bppBGR)) {
        return fg::fail(FG_ERR_WIC, WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT);
    }

    const uint32_t row_stride = (width * 3u + 3u) & ~3u;
    const uint32_t strip_rows = std::clamp((1u << 20) / row_stride, 1u, height);
    std::vector<uint8_t> strip(size_t{row_stride} * strip_rows, 0u);
    for (uint32_t y = 0; y < height; y += strip_rows) {
        const uint32_t rows = std::min(strip_rows, height - y);
        for (uint32_t row = 0; row < rows; ++row) {
            fill_row(y + row, strip.data() + size_t{row} * row_stride, row_ctx);
        }
        FG_HR(frame->WritePixels(rows, row_stride, rows * row_stride, strip.data()), FG_ERR_WIC);
    }
    FG_HR(frame->Commit(), FG_ERR_WIC);
    FG_HR(encoder->Commit(), FG_ERR_WIC);
    return read_stream_to_sink(stream.Get(), alloc, user, out_len);
}

}  // namespace fg

extern "C" FgStatus fg_image_decode(FgContext* ctx, const uint8_t* bytes, size_t len,
                                    FgImage** out) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(out);
        *out = nullptr;
        FG_REQUIRE(ctx && (bytes || len == 0));
        FG_ON_THREAD(ctx);
        if (len == 0) return fg::fail(FG_ERR_UNSUPPORTED_IMAGE, WINCODEC_ERR_UNKNOWNIMAGEFORMAT);
        if (len > UINT_MAX) return fg::fail(FG_ERR_TOO_LARGE, E_INVALIDARG);

        // The stream reads the caller's bytes in place. Everything that
        // refers to it is released before this function returns.
        ComPtr<IWICStream> stream;
        FG_HR(ctx->wic->CreateStream(&stream), FG_ERR_WIC);
        FG_HR(stream->InitializeFromMemory(const_cast<BYTE*>(bytes), static_cast<DWORD>(len)),
              FG_ERR_WIC);

        ComPtr<IWICBitmapDecoder> decoder;
        FG_DECODE(ctx->wic->CreateDecoderFromStream(stream.Get(), nullptr,
                                                    WICDecodeMetadataCacheOnDemand, &decoder));
        ComPtr<IWICBitmapFrameDecode> frame;
        FG_DECODE(decoder->GetFrame(0, &frame));

        UINT width = 0, height = 0;
        FG_DECODE(frame->GetSize(&width, &height));
        if (width == 0 || height == 0) return fg::fail(FG_ERR_BAD_IMAGE, WINCODEC_ERR_BADIMAGE);
        if (too_large(width, height)) return fg::fail(FG_ERR_TOO_LARGE, E_INVALIDARG);

        // Whatever the file holds (palette, greyscale, CMYK, 16 bits a
        // channel), ask for straight BGRA and premultiply it ourselves.
        ComPtr<IWICFormatConverter> converter;
        FG_HR(ctx->wic->CreateFormatConverter(&converter), FG_ERR_WIC);
        FG_DECODE(converter->Initialize(frame.Get(), GUID_WICPixelFormat32bppBGRA,
                                        WICBitmapDitherTypeNone, nullptr, 0.0,
                                        WICBitmapPaletteTypeCustom));

        auto image = std::make_unique<FgImage>();
        image->ctx = ctx;
        image->width = width;
        image->height = height;
        {
            Target target;
            if (const FgStatus status = create_bitmap(ctx, width, height, &image->bitmap, &target)) {
                return status;
            }
            // This is where the pixels are actually decoded, straight into
            // the image's memory.
            FG_DECODE(converter->CopyPixels(nullptr, target.stride, target.size, target.data));
            for (uint32_t y = 0; y < height; ++y) {
                BYTE* pixel = target.data + size_t{y} * target.stride;
                for (uint32_t x = 0; x < width; ++x, pixel += 4) {
                    const uint32_t alpha = pixel[3];
                    if (alpha == 255) continue;
                    pixel[0] = fg::premultiply(pixel[0], alpha);
                    pixel[1] = fg::premultiply(pixel[1], alpha);
                    pixel[2] = fg::premultiply(pixel[2], alpha);
                }
            }
        }

        ++ctx->live;
        *out = image.release();
        return FG_OK;
    });
}

namespace {

// The first frame of an encoded image. `stream` reads the caller's bytes in
// place, so all three must be released before the caller's function returns.
FgStatus open_frame(FgContext* ctx, const uint8_t* bytes, size_t len, ComPtr<IWICStream>* stream,
                    ComPtr<IWICBitmapDecoder>* decoder, ComPtr<IWICBitmapFrameDecode>* frame,
                    UINT* width, UINT* height) {
    if (len == 0) return fg::fail(FG_ERR_UNSUPPORTED_IMAGE, WINCODEC_ERR_UNKNOWNIMAGEFORMAT);
    if (len > UINT_MAX) return fg::fail(FG_ERR_TOO_LARGE, E_INVALIDARG);
    FG_HR(ctx->wic->CreateStream(stream->GetAddressOf()), FG_ERR_WIC);
    FG_HR((*stream)->InitializeFromMemory(const_cast<BYTE*>(bytes), static_cast<DWORD>(len)),
          FG_ERR_WIC);
    FG_DECODE(ctx->wic->CreateDecoderFromStream(stream->Get(), nullptr,
                                                WICDecodeMetadataCacheOnDemand,
                                                decoder->GetAddressOf()));
    FG_DECODE((*decoder)->GetFrame(0, frame->GetAddressOf()));
    FG_DECODE((*frame)->GetSize(width, height));
    if (*width == 0 || *height == 0) return fg::fail(FG_ERR_BAD_IMAGE, WINCODEC_ERR_BADIMAGE);
    return FG_OK;
}

}  // namespace

extern "C" FgStatus fg_image_probe(FgContext* ctx, const uint8_t* bytes, size_t len,
                                   uint32_t* width, uint32_t* height) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(width && height);
        *width = *height = 0;
        FG_REQUIRE(ctx && (bytes || len == 0));
        FG_ON_THREAD(ctx);
        ComPtr<IWICStream> stream;
        ComPtr<IWICBitmapDecoder> decoder;
        ComPtr<IWICBitmapFrameDecode> frame;
        UINT full_width = 0, full_height = 0;
        if (const FgStatus status = open_frame(ctx, bytes, len, &stream, &decoder, &frame,
                                               &full_width, &full_height)) {
            return status;
        }
        *width = full_width;
        *height = full_height;
        return FG_OK;
    });
}

extern "C" FgStatus fg_image_decode_scaled(FgContext* ctx, const uint8_t* bytes, size_t len,
                                           uint32_t width, uint32_t height, FgImage** out) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(out);
        *out = nullptr;
        FG_REQUIRE(ctx && (bytes || len == 0) && width > 0 && height > 0);
        FG_ON_THREAD(ctx);

        ComPtr<IWICStream> stream;
        ComPtr<IWICBitmapDecoder> decoder;
        ComPtr<IWICBitmapFrameDecode> frame;
        UINT full_width = 0, full_height = 0;
        if (const FgStatus status = open_frame(ctx, bytes, len, &stream, &decoder, &frame,
                                               &full_width, &full_height)) {
            return status;
        }
        // Never larger than the file's own pixels: drawing enlarges.
        if (width > full_width) width = full_width;
        if (height > full_height) height = full_height;
        if (width == full_width && height == full_height) {
            // Nothing to scale: exactly what fg_image_decode makes.
            frame.Reset();
            decoder.Reset();
            stream.Reset();
            return fg_image_decode(ctx, bytes, len, out);
        }
        if (too_large(width, height)) return fg::fail(FG_ERR_TOO_LARGE, E_INVALIDARG);

        // The pixels at the wanted size, premultiplied.
        ComPtr<IWICBitmapSource> pixels;
        GUID container{};
        FG_DECODE(decoder->GetContainerFormat(&container));
        if (IsEqualGUID(container, GUID_ContainerFormatJpeg)) {
            // A JPEG has no transparency, so it can be scaled before it is
            // converted. A scaler placed directly on the decoder has the
            // decoder leave detail out (1/2, 1/4, 1/8) instead of decoding
            // everything and throwing most of it away.
            ComPtr<IWICBitmapScaler> scaler;
            FG_HR(ctx->wic->CreateBitmapScaler(&scaler), FG_ERR_WIC);
            if (SUCCEEDED(scaler->Initialize(frame.Get(), width, height,
                                             WICBitmapInterpolationModeFant))) {
                ComPtr<IWICFormatConverter> converter;
                FG_HR(ctx->wic->CreateFormatConverter(&converter), FG_ERR_WIC);
                if (SUCCEEDED(converter->Initialize(scaler.Get(), GUID_WICPixelFormat32bppPBGRA,
                                                    WICBitmapDitherTypeNone, nullptr, 0.0,
                                                    WICBitmapPaletteTypeCustom))) {
                    pixels = converter;
                }
            }
        }
        if (!pixels) {
            // Scaling mixes neighbouring pixels, which is only right for
            // premultiplied colour: convert first, then scale.
            ComPtr<IWICFormatConverter> converter;
            FG_HR(ctx->wic->CreateFormatConverter(&converter), FG_ERR_WIC);
            FG_DECODE(converter->Initialize(frame.Get(), GUID_WICPixelFormat32bppPBGRA,
                                            WICBitmapDitherTypeNone, nullptr, 0.0,
                                            WICBitmapPaletteTypeCustom));
            ComPtr<IWICBitmapScaler> scaler;
            FG_HR(ctx->wic->CreateBitmapScaler(&scaler), FG_ERR_WIC);
            FG_DECODE(scaler->Initialize(converter.Get(), width, height,
                                         WICBitmapInterpolationModeFant));
            pixels = scaler;
        }

        auto image = std::make_unique<FgImage>();
        image->ctx = ctx;
        image->width = width;
        image->height = height;
        {
            Target target;
            if (const FgStatus status = create_bitmap(ctx, width, height, &image->bitmap, &target)) {
                return status;
            }
            // This is where the pixels are decoded and scaled, a few rows
            // at a time, straight into the image's memory.
            FG_DECODE(pixels->CopyPixels(nullptr, target.stride, target.size, target.data));
        }

        ++ctx->live;
        *out = image.release();
        return FG_OK;
    });
}

extern "C" FgStatus fg_image_from_rgba(FgContext* ctx, uint32_t width, uint32_t height,
                                       const uint8_t* rgba, size_t len, FgImage** out) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(out);
        *out = nullptr;
        FG_REQUIRE(ctx && rgba && width > 0 && height > 0);
        FG_ON_THREAD(ctx);
        if (too_large(width, height)) return fg::fail(FG_ERR_TOO_LARGE, E_INVALIDARG);
        FG_REQUIRE(len == size_t{width} * height * 4);

        auto image = std::make_unique<FgImage>();
        image->ctx = ctx;
        image->width = width;
        image->height = height;
        {
            Target target;
            if (const FgStatus status = create_bitmap(ctx, width, height, &image->bitmap, &target)) {
                return status;
            }
            for (uint32_t y = 0; y < height; ++y) {
                const uint8_t* from = rgba + size_t{y} * width * 4;
                BYTE* to = target.data + size_t{y} * target.stride;
                for (uint32_t x = 0; x < width; ++x, from += 4, to += 4) {
                    const uint32_t alpha = from[3];
                    to[0] = fg::premultiply(from[2], alpha);
                    to[1] = fg::premultiply(from[1], alpha);
                    to[2] = fg::premultiply(from[0], alpha);
                    to[3] = from[3];
                }
            }
        }

        ++ctx->live;
        *out = image.release();
        return FG_OK;
    });
}

extern "C" void fg_image_destroy(FgImage* image) {
    if (!image) return;
    --image->ctx->live;
    delete image;
}

extern "C" FgStatus fg_image_size(const FgImage* image, uint32_t* width, uint32_t* height) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(image && width && height);
        *width = image->width;
        *height = image->height;
        return FG_OK;
    });
}

extern "C" FgStatus fg_image_read_rgba(const FgImage* image, uint8_t* out, size_t out_len) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(image && out);
        FG_ON_THREAD(image->ctx);
        FG_REQUIRE(out_len == size_t{image->width} * image->height * 4);
        FG_HR(fg::read_rgba(image->bitmap.Get(), image->width, image->height, out), FG_ERR_WIC);
        return FG_OK;
    });
}

namespace {

struct RgbaSlice {
    const uint8_t* data = nullptr;
    uint32_t width = 0;
};

void rgba_to_bgra_row(uint32_t y, uint8_t* out, void* ctx) {
    const auto* slice = static_cast<const RgbaSlice*>(ctx);
    const uint8_t* src = slice->data + size_t{y} * slice->width * 4u;
    for (uint32_t x = 0; x < slice->width; ++x, src += 4, out += 4) {
        out[0] = src[2];
        out[1] = src[1];
        out[2] = src[0];
        out[3] = src[3];
    }
}

void rgba_to_bgr_row(uint32_t y, uint8_t* out, void* ctx) {
    const auto* slice = static_cast<const RgbaSlice*>(ctx);
    const uint8_t* src = slice->data + size_t{y} * slice->width * 4u;
    for (uint32_t x = 0; x < slice->width; ++x, src += 4, out += 3) {
        const uint32_t alpha = src[3];
        if (alpha == 255) {
            out[0] = src[2];
            out[1] = src[1];
            out[2] = src[0];
        } else if (alpha == 0) {
            out[0] = 0;
            out[1] = 0;
            out[2] = 0;
        } else {
            out[0] = fg::premultiply(src[2], alpha);
            out[1] = fg::premultiply(src[1], alpha);
            out[2] = fg::premultiply(src[0], alpha);
        }
    }
}

}  // namespace

extern "C" FgStatus fg_encode_rgba_png(FgContext* ctx, uint32_t width, uint32_t height,
                                       const uint8_t* rgba, size_t len, FgAllocFn alloc, void* user,
                                       size_t* out_len) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(out_len);
        *out_len = 0;
        FG_REQUIRE(ctx && rgba && alloc && width > 0 && height > 0);
        FG_ON_THREAD(ctx);
        if (width > FG_MAX_ENCODE_SIDE || height > FG_MAX_ENCODE_SIDE) {
            return fg::fail(FG_ERR_TOO_LARGE, E_INVALIDARG);
        }
        FG_REQUIRE(len == size_t{width} * height * 4u);
        RgbaSlice slice{rgba, width};
        return fg::encode_mem_png(ctx->wic.Get(), width, height, rgba_to_bgra_row, &slice, alloc,
                                  user, out_len);
    });
}

extern "C" FgStatus fg_encode_rgba_jpeg(FgContext* ctx, uint32_t width, uint32_t height,
                                        const uint8_t* rgba, size_t len, float quality,
                                        FgAllocFn alloc, void* user, size_t* out_len) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(out_len);
        *out_len = 0;
        FG_REQUIRE(ctx && rgba && alloc && width > 0 && height > 0 && std::isfinite(quality));
        FG_ON_THREAD(ctx);
        if (width > FG_MAX_ENCODE_SIDE || height > FG_MAX_ENCODE_SIDE) {
            return fg::fail(FG_ERR_TOO_LARGE, E_INVALIDARG);
        }
        FG_REQUIRE(len == size_t{width} * height * 4u);
        RgbaSlice slice{rgba, width};
        return fg::encode_mem_jpeg(ctx->wic.Get(), width, height, quality, rgba_to_bgr_row, &slice,
                                   alloc, user, out_len);
    });
}
