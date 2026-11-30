// The per-thread context (COM, the Direct2D and WIC factories, a reference to
// the process-wide font cache), the glyph cache budget, error reporting, and
// UTF-8 decoding.

#include "common.h"

#include <psapi.h>

#include <algorithm>

namespace {

thread_local HRESULT t_last_hresult = S_OK;

// Decodes one scalar value from the start of `p`. Returns how many bytes it
// used, or 0 if the bytes there are not well-formed UTF-8.
size_t decode_utf8(const unsigned char* p, size_t available, uint32_t* out) {
    const auto continues = [&](size_t index) {
        return index < available && (p[index] & 0xC0) == 0x80;
    };
    const uint32_t lead = p[0];
    if (lead < 0x80) {
        *out = lead;
        return 1;
    }
    if (lead >= 0xC2 && lead <= 0xDF) {
        if (!continues(1)) return 0;
        *out = ((lead & 0x1F) << 6) | (p[1] & 0x3Fu);
        return 2;
    }
    if (lead >= 0xE0 && lead <= 0xEF) {
        if (!continues(1) || !continues(2)) return 0;
        const uint32_t c = ((lead & 0x0F) << 12) | ((p[1] & 0x3Fu) << 6) | (p[2] & 0x3Fu);
        if (c < 0x800 || (c >= 0xD800 && c <= 0xDFFF)) return 0;  // overlong, surrogate
        *out = c;
        return 3;
    }
    if (lead >= 0xF0 && lead <= 0xF4) {
        if (!continues(1) || !continues(2) || !continues(3)) return 0;
        const uint32_t c = ((lead & 0x07) << 18) | ((p[1] & 0x3Fu) << 12) |
                           ((p[2] & 0x3Fu) << 6) | (p[3] & 0x3Fu);
        if (c < 0x10000 || c > 0x10FFFF) return 0;  // overlong, out of range
        *out = c;
        return 4;
    }
    return 0;
}

// Characters that would make DirectWrite start a new line or jump to a tab
// stop. Line breaking is the caller's job, so each is laid out as a space.
bool breaks_line(uint32_t c) {
    return (c >= 0x09 && c <= 0x0D) || c == 0x85 || c == 0x2028 || c == 0x2029;
}

}  // namespace

namespace fg {

FgStatus fail(FgStatus status, HRESULT hr) noexcept {
    t_last_hresult = hr;
    return status;
}

FgStatus fail_hr(HRESULT hr, FgStatus subsystem) noexcept {
    return fail(hr == E_OUTOFMEMORY ? FG_ERR_OUT_OF_MEMORY : subsystem, hr);
}

Utf16::Utf16(const char* utf8, size_t len, bool single_line) {
    // UTF-16 never needs more code units than UTF-8 needs bytes.
    if (len > kStack) {
        heap_ = std::make_unique_for_overwrite<wchar_t[]>(len);
        data_ = heap_.get();
    }
    const auto* bytes = reinterpret_cast<const unsigned char*>(utf8);
    size_t at = 0;
    while (at < len) {
        uint32_t c = 0xFFFD;
        const size_t used = decode_utf8(bytes + at, len - at, &c);
        at += used ? used : 1;
        if (single_line && breaks_line(c)) c = L' ';
        if (c < 0x10000) {
            data_[size_++] = static_cast<wchar_t>(c);
        } else {
            c -= 0x10000;
            data_[size_++] = static_cast<wchar_t>(0xD800 + (c >> 10));
            data_[size_++] = static_cast<wchar_t>(0xDC00 + (c & 0x3FF));
        }
        ++chars_;
    }
}

uint64_t private_bytes() { return fg_process_private_bytes(); }

}  // namespace fg

FgContext::~FgContext() {
    // The factories must go before COM does.
    wic.Reset();
    d2d.Reset();
    dwrite.Reset();
    if (cache_held) fg::cache_release();
    if (com_owned) CoUninitialize();
}

extern "C" int32_t fg_last_hresult(void) { return static_cast<int32_t>(t_last_hresult); }

extern "C" uint64_t fg_process_private_bytes(void) {
    PROCESS_MEMORY_COUNTERS_EX counters{};
    counters.cb = sizeof(counters);
    if (!GetProcessMemoryInfo(GetCurrentProcess(),
                              reinterpret_cast<PROCESS_MEMORY_COUNTERS*>(&counters),
                              sizeof(counters))) {
        return 0;
    }
    return counters.PrivateUsage;
}

extern "C" FgStatus fg_context_create(FgContext** out) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(out);
        *out = nullptr;
        auto ctx = std::make_unique<FgContext>();
        ctx->thread_id = GetCurrentThreadId();

        // S_OK and S_FALSE (already initialised in this mode) both have to be
        // balanced. RPC_E_CHANGED_MODE means the thread is already in the
        // multithreaded apartment, which works as well and is not ours to end.
        const HRESULT com =
            CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        if (FAILED(com) && com != RPC_E_CHANGED_MODE) return fg::fail(FG_ERR_COM, com);
        ctx->com_owned = SUCCEEDED(com);

        // DirectWrite: the process's one factory and font cache. Needs
        // IDWriteFactory5 (Windows 10 version 1703).
        FG_HR(fg::cache_acquire(&ctx->dwrite), FG_ERR_DWRITE);
        ctx->cache_held = true;
        ctx->glyph_budget = fg::default_glyph_budget();

        D2D1_FACTORY_OPTIONS options{};
        options.debugLevel = D2D1_DEBUG_LEVEL_NONE;
        FG_HR(D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, __uuidof(ID2D1Factory),
                                &options, reinterpret_cast<void**>(ctx->d2d.GetAddressOf())),
              FG_ERR_D2D);

        FG_HR(CoCreateInstance(CLSID_WICImagingFactory, nullptr, CLSCTX_INPROC_SERVER,
                               IID_PPV_ARGS(&ctx->wic)),
              FG_ERR_WIC);

        *out = ctx.release();
        return FG_OK;
    });
}

extern "C" FgStatus fg_context_destroy(FgContext* ctx) {
    return fg::guarded([&]() -> FgStatus {
        if (!ctx) return FG_OK;
        FG_ON_THREAD(ctx);
        if (ctx->live != 0) return fg::fail(FG_ERR_BUSY, HRESULT_FROM_WIN32(ERROR_BUSY));
        delete ctx;
        return FG_OK;
    });
}

extern "C" FgStatus fg_context_glyph_stats(FgContext* ctx, FgGlyphStats* out) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(ctx && out);
        FG_ON_THREAD(ctx);
        out->estimate = ctx->glyph_estimate;
        out->budget = ctx->glyph_budget;
        out->generations = ctx->glyph_generations;
        return FG_OK;
    });
}

extern "C" FgStatus fg_context_set_glyph_budget(FgContext* ctx, uint64_t bytes) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(ctx);
        FG_ON_THREAD(ctx);
        ctx->glyph_budget = bytes;
        return FG_OK;
    });
}

extern "C" FgStatus fg_context_trim_glyphs(FgContext* ctx) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(ctx);
        FG_ON_THREAD(ctx);
        FG_HR(fg::new_d2d_generation(ctx), FG_ERR_D2D);
        return FG_OK;
    });
}
