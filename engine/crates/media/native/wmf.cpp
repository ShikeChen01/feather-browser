// Thin RAII Windows Media Foundation backend for `feather-media`.
//
// Owns:
// - Thread-safe ref-counted `MFStartup` / `MFShutdown` lifecycle.
// - Per-decoder COM initialization (`COINIT_MULTITHREADED`, gracefully
//   tolerating `RPC_E_CHANGED_MODE` when a thread is already STA).
// - Zero-disk in-memory `SHCreateMemStream` + `MFCreateMFByteStreamOnStream`
//   with `MF_BYTESTREAM_CONTENT_TYPE` and `MF_BYTESTREAM_ORIGIN_NAME` hints.
// - Strict pre-decode validation of video dimensions (<= 4096x4096) and audio
//   parameters before configuring decoders or copying samples.

#include "feather_media.h"
#include "fm_internal.h"

#include <windows.h>
#include <objbase.h>
#include <shlwapi.h>
#include <mfapi.h>
#include <mfidl.h>
#include <mfreadwrite.h>
#include <mferror.h>
#include <propidl.h>
#include <wrl/client.h>

#include <cmath>
#include <cstdint>
#include <cstring>
#include <limits>
#include <memory>
#include <mutex>
#include <new>

using Microsoft::WRL::ComPtr;

namespace {

constexpr double kHnsPerSecond = 10000000.0;
constexpr int kMaxEmptyReads = 64;
constexpr size_t kMaxMemoryBytes = 64u * 1024u * 1024u;

// Cast MF_SOURCE_READER_* enum constants (defined as untyped signed enum values
// in mfreadwrite.h) to DWORD once so /W4 compiles with zero C4245 warnings.
constexpr DWORD kStreamAll = static_cast<DWORD>(MF_SOURCE_READER_ALL_STREAMS);
constexpr DWORD kStreamFirstVideo = static_cast<DWORD>(MF_SOURCE_READER_FIRST_VIDEO_STREAM);
constexpr DWORD kStreamFirstAudio = static_cast<DWORD>(MF_SOURCE_READER_FIRST_AUDIO_STREAM);
constexpr DWORD kStreamMediaSource = static_cast<DWORD>(MF_SOURCE_READER_MEDIASOURCE);

thread_local HRESULT t_last_hresult = S_OK;

FmStatus fail(FmStatus status, HRESULT hr) noexcept {
    t_last_hresult = hr;
    return status;
}

FmStatus fail_hr(HRESULT hr, FmStatus fallback) noexcept {
    if (hr == E_OUTOFMEMORY) {
        return fail(FM_ERR_OUT_OF_MEMORY, hr);
    }
    if (hr == HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND) ||
        hr == HRESULT_FROM_WIN32(ERROR_PATH_NOT_FOUND) ||
        hr == HRESULT_FROM_WIN32(ERROR_ACCESS_DENIED) ||
        hr == STG_E_FILENOTFOUND ||
        hr == STG_E_PATHNOTFOUND ||
        hr == STG_E_ACCESSDENIED) {
        return fail(FM_ERR_IO, hr);
    }
    if (hr == MF_E_UNSUPPORTED_BYTESTREAM_TYPE ||
        hr == MF_E_UNSUPPORTED_SCHEME ||
        hr == MF_E_TOPO_CODEC_NOT_FOUND ||
        hr == MF_E_INVALIDMEDIATYPE ||
        hr == MF_E_NO_MORE_TYPES ||
        hr == MF_E_UNSUPPORTED_REPRESENTATION) {
        return fail(FM_ERR_UNSUPPORTED_FORMAT, hr);
    }
    if (hr == MF_E_INVALID_FILE_FORMAT ||
        hr == MF_E_INVALID_FORMAT ||
        hr == MF_E_INVALIDSTREAMNUMBER ||
        hr == MF_E_INVALID_STREAM_DATA ||
        hr == MF_E_END_OF_STREAM) {
        return fail(FM_ERR_BAD_MEDIA, hr);
    }
    return fail(fallback, hr);
}

template <typename Body>
FmStatus guarded(Body&& body) noexcept {
    try {
        return body();
    } catch (const std::bad_alloc&) {
        return fail(FM_ERR_OUT_OF_MEMORY, E_OUTOFMEMORY);
    } catch (...) {
        return fail(FM_ERR_INTERNAL, E_UNEXPECTED);
    }
}

// Media Foundation and the memory stream are loaded on first use, not
// linked: a process that never plays media (most pages) never maps
// mfplat.dll, mfreadwrite.dll or shlwapi.dll, which keeps its idle memory
// what it was. Each entry point is looked up once.
struct MfApi {
    decltype(&::MFStartup) startup = nullptr;
    decltype(&::MFShutdown) shutdown = nullptr;
    decltype(&::MFCreateMediaType) create_media_type = nullptr;
    decltype(&::MFCreateAttributes) create_attributes = nullptr;
    decltype(&::MFCreateMFByteStreamOnStream) byte_stream_on_stream = nullptr;
    decltype(&::MFGetStrideForBitmapInfoHeader) stride_for_bitmap = nullptr;
    decltype(&::MFCreateSourceReaderFromByteStream) reader_from_byte_stream = nullptr;
    decltype(&::MFCreateSourceReaderFromURL) reader_from_url = nullptr;
    decltype(&::SHCreateMemStream) create_mem_stream = nullptr;
    bool ok = false;
};

template <typename F>
void bind_proc(F& out, HMODULE module, const char* name) noexcept {
    if (module != nullptr && out == nullptr) {
        out = reinterpret_cast<F>(reinterpret_cast<void*>(GetProcAddress(module, name)));
    }
}

const MfApi& mf_api() noexcept {
    static const MfApi api = [] {
        MfApi a;
        const DWORD flags = LOAD_LIBRARY_SEARCH_SYSTEM32;
        HMODULE plat = LoadLibraryExW(L"mfplat.dll", nullptr, flags);
        HMODULE rw = LoadLibraryExW(L"mfreadwrite.dll", nullptr, flags);
        HMODULE shl = LoadLibraryExW(L"shlwapi.dll", nullptr, flags);
        bind_proc(a.startup, plat, "MFStartup");
        bind_proc(a.shutdown, plat, "MFShutdown");
        bind_proc(a.create_media_type, plat, "MFCreateMediaType");
        bind_proc(a.create_attributes, plat, "MFCreateAttributes");
        bind_proc(a.byte_stream_on_stream, plat, "MFCreateMFByteStreamOnStream");
        bind_proc(a.stride_for_bitmap, plat, "MFGetStrideForBitmapInfoHeader");
        if (a.stride_for_bitmap == nullptr) {
            bind_proc(a.stride_for_bitmap, LoadLibraryExW(L"evr.dll", nullptr, flags),
                      "MFGetStrideForBitmapInfoHeader");
        }
        bind_proc(a.reader_from_byte_stream, rw, "MFCreateSourceReaderFromByteStream");
        bind_proc(a.reader_from_url, rw, "MFCreateSourceReaderFromURL");
        bind_proc(a.create_mem_stream, shl, "SHCreateMemStream");
        a.ok = a.startup != nullptr && a.shutdown != nullptr && a.create_media_type != nullptr &&
               a.create_attributes != nullptr && a.byte_stream_on_stream != nullptr &&
               a.reader_from_byte_stream != nullptr && a.reader_from_url != nullptr &&
               a.create_mem_stream != nullptr;
        return a;
    }();
    return api;
}

HRESULT dyn_MFStartup(ULONG version) noexcept {
    const MfApi& a = mf_api();
    return a.ok ? a.startup(version, MFSTARTUP_FULL) : HRESULT_FROM_WIN32(ERROR_MOD_NOT_FOUND);
}

HRESULT dyn_MFShutdown() noexcept {
    const MfApi& a = mf_api();
    return a.ok ? a.shutdown() : S_OK;
}

HRESULT dyn_MFCreateMediaType(IMFMediaType** out) noexcept {
    const MfApi& a = mf_api();
    return a.ok ? a.create_media_type(out) : HRESULT_FROM_WIN32(ERROR_MOD_NOT_FOUND);
}

HRESULT dyn_MFCreateAttributes(IMFAttributes** out, UINT32 size) noexcept {
    const MfApi& a = mf_api();
    return a.ok ? a.create_attributes(out, size) : HRESULT_FROM_WIN32(ERROR_MOD_NOT_FOUND);
}

HRESULT dyn_MFCreateMFByteStreamOnStream(IStream* stream, IMFByteStream** out) noexcept {
    const MfApi& a = mf_api();
    return a.ok ? a.byte_stream_on_stream(stream, out) : HRESULT_FROM_WIN32(ERROR_MOD_NOT_FOUND);
}

HRESULT dyn_MFGetStrideForBitmapInfoHeader(DWORD format, DWORD width, LONG* stride) noexcept {
    const MfApi& a = mf_api();
    return a.stride_for_bitmap != nullptr ? a.stride_for_bitmap(format, width, stride) : E_NOTIMPL;
}

HRESULT dyn_MFCreateSourceReaderFromByteStream(IMFByteStream* stream, IMFAttributes* attrs,
                                               IMFSourceReader** out) noexcept {
    const MfApi& a = mf_api();
    return a.ok ? a.reader_from_byte_stream(stream, attrs, out) : HRESULT_FROM_WIN32(ERROR_MOD_NOT_FOUND);
}

HRESULT dyn_MFCreateSourceReaderFromURL(LPCWSTR url, IMFAttributes* attrs, IMFSourceReader** out) noexcept {
    const MfApi& a = mf_api();
    return a.ok ? a.reader_from_url(url, attrs, out) : HRESULT_FROM_WIN32(ERROR_MOD_NOT_FOUND);
}

IStream* dyn_SHCreateMemStream(const BYTE* bytes, UINT len) noexcept {
    const MfApi& a = mf_api();
    return a.ok ? a.create_mem_stream(bytes, len) : nullptr;
}

// Process-wide, mutex-serialized Media Foundation lifetime manager.
// Intentionally heap-allocated without static destruction so concurrent
// teardown at process exit never races with an active decoder.
struct MfRuntime {
    std::mutex mu;
    uint64_t ref_count = 0;

    static MfRuntime& instance() {
        static auto* rt = new MfRuntime();
        return *rt;
    }

    HRESULT acquire() noexcept {
        std::lock_guard<std::mutex> lock(mu);
        if (ref_count == 0) {
            const HRESULT hr = dyn_MFStartup(MF_VERSION);
            if (FAILED(hr)) {
                return hr;
            }
        }
        ++ref_count;
        return S_OK;
    }

    void release() noexcept {
        std::lock_guard<std::mutex> lock(mu);
        if (ref_count == 0) {
            return;
        }
        --ref_count;
        if (ref_count == 0) {
            (void)dyn_MFShutdown();
        }
    }
};

// RAII wrapper for `PROPVARIANT`.
struct PropVarGuard {
    PROPVARIANT value{};

    PropVarGuard() noexcept { PropVariantInit(&value); }
    PropVarGuard(const PropVarGuard&) = delete;
    PropVarGuard& operator=(const PropVarGuard&) = delete;
    ~PropVarGuard() noexcept { (void)PropVariantClear(&value); }
};

// RAII unlock for `IMFMediaBuffer`.
struct MediaBufferLock {
    IMFMediaBuffer* buf = nullptr;
    BYTE* data = nullptr;
    DWORD max_len = 0;
    DWORD cur_len = 0;

    HRESULT lock(IMFMediaBuffer* target) noexcept {
        buf = target;
        const HRESULT hr = buf->Lock(&data, &max_len, &cur_len);
        if (FAILED(hr)) {
            buf = nullptr;
            data = nullptr;
            max_len = 0;
            cur_len = 0;
        }
        return hr;
    }

    ~MediaBufferLock() noexcept {
        if (buf) {
            (void)buf->Unlock();
        }
    }
};

// RAII unlock for `IMF2DBuffer2`.
struct Buffer2DLock {
    IMF2DBuffer2* buf = nullptr;
    BYTE* scanline0 = nullptr;
    LONG pitch = 0;
    BYTE* buf_start = nullptr;
    DWORD buf_len = 0;

    HRESULT lock(IMF2DBuffer2* target) noexcept {
        buf = target;
        const HRESULT hr = buf->Lock2DSize(
            MF2DBuffer_LockFlags_Read, &scanline0, &pitch, &buf_start, &buf_len);
        if (FAILED(hr)) {
            buf = nullptr;
            scanline0 = nullptr;
            pitch = 0;
            buf_start = nullptr;
            buf_len = 0;
        }
        return hr;
    }

    ~Buffer2DLock() noexcept {
        if (buf) {
            (void)buf->Unlock2D();
        }
    }
};

struct VideoGeometry {
    uint32_t frame_width = 0;
    uint32_t frame_height = 0;
    uint32_t crop_x = 0;
    uint32_t crop_y = 0;
    uint32_t crop_width = 0;
    uint32_t crop_height = 0;
    int32_t default_stride = 0;
    double fps = 0.0;
};

struct AudioFormat {
    bool is_float = false;
    uint32_t channels = 0;
    uint32_t sample_rate = 0;
    uint32_t bits_per_sample = 0;
    uint32_t native_bits_per_sample = 0;
};

bool validate_video_dimensions(uint32_t width, uint32_t height, FmStatus* out_err) noexcept {
    if (width == 0 || height == 0) {
        *out_err = fail(FM_ERR_BAD_MEDIA, MF_E_INVALIDMEDIATYPE);
        return false;
    }
    if (width > FM_MAX_VIDEO_WIDTH || height > FM_MAX_VIDEO_HEIGHT) {
        *out_err = fail(FM_ERR_TOO_LARGE, E_INVALIDARG);
        return false;
    }
    return true;
}

bool validate_audio_params(uint32_t channels, uint32_t sample_rate, FmStatus* out_err) noexcept {
    if (channels == 0 || sample_rate == 0) {
        *out_err = fail(FM_ERR_BAD_MEDIA, MF_E_INVALIDMEDIATYPE);
        return false;
    }
    if (channels > FM_MAX_AUDIO_CHANNELS || sample_rate > FM_MAX_AUDIO_SAMPLE_RATE) {
        *out_err = fail(FM_ERR_TOO_LARGE, E_INVALIDARG);
        return false;
    }
    return true;
}

double extract_fps(IMFMediaType* media_type) noexcept {
    UINT32 num = 0;
    UINT32 den = 0;
    if (SUCCEEDED(MFGetAttributeRatio(media_type, MF_MT_FRAME_RATE, &num, &den)) &&
        num > 0 && den > 0) {
        const double rate = static_cast<double>(num) / static_cast<double>(den);
        if (std::isfinite(rate) && rate > 0.0) {
            return rate;
        }
    }
    return 0.0;
}

FmStatus parse_video_geometry(IMFMediaType* media_type, double fallback_fps, VideoGeometry* out) noexcept {
    UINT32 width = 0;
    UINT32 height = 0;
    const HRESULT hr_size = MFGetAttributeSize(media_type, MF_MT_FRAME_SIZE, &width, &height);
    if (FAILED(hr_size)) {
        return fail_hr(hr_size, FM_ERR_BAD_MEDIA);
    }
    FmStatus dim_err = FM_OK;
    if (!validate_video_dimensions(width, height, &dim_err)) {
        return dim_err;
    }

    int32_t stride = 0;
    UINT32 stride_raw = 0;
    if (SUCCEEDED(media_type->GetUINT32(MF_MT_DEFAULT_STRIDE, &stride_raw))) {
        stride = static_cast<int32_t>(stride_raw);
    } else {
        LONG computed = 0;
        if (SUCCEEDED(dyn_MFGetStrideForBitmapInfoHeader(
                MFVideoFormat_RGB32.Data1, width, &computed))) {
            stride = static_cast<int32_t>(computed);
        } else {
            stride = static_cast<int32_t>(width * 4u);
        }
    }

    uint32_t crop_x = 0;
    uint32_t crop_y = 0;
    uint32_t crop_w = width;
    uint32_t crop_h = height;

    MFVideoArea aperture{};
    UINT32 blob_size = 0;
    if (SUCCEEDED(media_type->GetBlob(
            MF_MT_MINIMUM_DISPLAY_APERTURE,
            reinterpret_cast<UINT8*>(&aperture),
            sizeof(aperture),
            &blob_size)) &&
        blob_size == sizeof(aperture)) {
        const int32_t ax = aperture.OffsetX.value;
        const int32_t ay = aperture.OffsetY.value;
        const int32_t aw = aperture.Area.cx;
        const int32_t ah = aperture.Area.cy;
        if (ax >= 0 && ay >= 0 && aw > 0 && ah > 0 &&
            static_cast<uint64_t>(ax) + static_cast<uint64_t>(aw) <= width &&
            static_cast<uint64_t>(ay) + static_cast<uint64_t>(ah) <= height) {
            crop_x = static_cast<uint32_t>(ax);
            crop_y = static_cast<uint32_t>(ay);
            crop_w = static_cast<uint32_t>(aw);
            crop_h = static_cast<uint32_t>(ah);
        }
    }

    double fps = extract_fps(media_type);
    if (fps <= 0.0) {
        fps = fallback_fps;
    }

    out->frame_width = width;
    out->frame_height = height;
    out->crop_x = crop_x;
    out->crop_y = crop_y;
    out->crop_width = crop_w;
    out->crop_height = crop_h;
    out->default_stride = stride;
    out->fps = fps;
    return FM_OK;
}

FmStatus parse_audio_format(IMFMediaType* media_type, uint32_t native_bits, AudioFormat* out) noexcept {
    GUID subtype{};
    const HRESULT hr_sub = media_type->GetGUID(MF_MT_SUBTYPE, &subtype);
    if (FAILED(hr_sub)) {
        return fail_hr(hr_sub, FM_ERR_BAD_MEDIA);
    }

    bool is_float = false;
    if (IsEqualGUID(subtype, MFAudioFormat_Float)) {
        is_float = true;
    } else if (IsEqualGUID(subtype, MFAudioFormat_PCM)) {
        is_float = false;
    } else {
        return fail(FM_ERR_UNSUPPORTED_FORMAT, MF_E_INVALIDMEDIATYPE);
    }

    UINT32 channels = 0;
    UINT32 sample_rate = 0;
    UINT32 bits = 0;
    const HRESULT hr_ch = media_type->GetUINT32(MF_MT_AUDIO_NUM_CHANNELS, &channels);
    const HRESULT hr_sr = media_type->GetUINT32(MF_MT_AUDIO_SAMPLES_PER_SECOND, &sample_rate);
    const HRESULT hr_bp = media_type->GetUINT32(MF_MT_AUDIO_BITS_PER_SAMPLE, &bits);
    if (FAILED(hr_ch) || FAILED(hr_sr)) {
        return fail(FM_ERR_BAD_MEDIA, FAILED(hr_ch) ? hr_ch : hr_sr);
    }
    if (FAILED(hr_bp) || bits == 0) {
        bits = is_float ? 32u : 16u;
    }

    FmStatus param_err = FM_OK;
    if (!validate_audio_params(channels, sample_rate, &param_err)) {
        return param_err;
    }
    if (is_float) {
        if (bits != 32u) {
            return fail(FM_ERR_UNSUPPORTED_FORMAT, MF_E_INVALIDMEDIATYPE);
        }
    } else {
        if (bits != 8u && bits != 16u && bits != 24u && bits != 32u) {
            return fail(FM_ERR_UNSUPPORTED_FORMAT, MF_E_INVALIDMEDIATYPE);
        }
    }

    out->is_float = is_float;
    out->channels = channels;
    out->sample_rate = sample_rate;
    out->bits_per_sample = bits;
    out->native_bits_per_sample = native_bits != 0 ? native_bits : bits;
    return FM_OK;
}

void copy_bgrx_row_to_rgba(const uint8_t* src, uint8_t* dst, uint32_t width) noexcept {
    for (uint32_t x = 0; x < width; ++x) {
        const size_t idx = static_cast<size_t>(x) * 4u;
        dst[idx + 0u] = src[idx + 2u];
        dst[idx + 1u] = src[idx + 1u];
        dst[idx + 2u] = src[idx + 0u];
        dst[idx + 3u] = 0xFFu;
    }
}

double hns_to_secs(LONGLONG hns) noexcept {
    if (hns <= 0) {
        return 0.0;
    }
    return static_cast<double>(hns) / kHnsPerSecond;
}

}  // namespace

struct FmDecoder {
    DWORD owner_thread_id = 0;
    bool com_owned = false;
    bool mf_owned = false;

    // Released before `mf_owned` and `com_owned` in the destructor.
    ComPtr<IMFSourceReader> reader;
    ComPtr<IMFByteStream> byte_stream;
    ComPtr<IStream> mem_stream;

    bool has_video = false;
    bool has_audio = false;
    bool seekable = false;
    double duration_secs = 0.0;

    VideoGeometry video{};
    AudioFormat audio{};

    FmDecoder() = default;
    FmDecoder(const FmDecoder&) = delete;
    FmDecoder& operator=(const FmDecoder&) = delete;

    ~FmDecoder() noexcept {
        // Release all COM / Media Foundation objects BEFORE shutting down MF
        // and BEFORE uninitializing COM on this thread.
        reader.Reset();
        byte_stream.Reset();
        mem_stream.Reset();
        if (mf_owned) {
            MfRuntime::instance().release();
            mf_owned = false;
        }
        if (com_owned) {
            CoUninitialize();
            com_owned = false;
        }
    }

    FmStatus init_runtime() noexcept {
        owner_thread_id = GetCurrentThreadId();

        // Prefer MTA for WMF, but accept an already-initialized STA thread
        // (RPC_E_CHANGED_MODE) without taking ownership of its COM lifetime.
        const HRESULT hr_com = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
        if (FAILED(hr_com) && hr_com != RPC_E_CHANGED_MODE) {
            return fail(FM_ERR_COM, hr_com);
        }
        com_owned = SUCCEEDED(hr_com);

        const HRESULT hr_mf = MfRuntime::instance().acquire();
        if (FAILED(hr_mf)) {
            return fail(FM_ERR_MF, hr_mf);
        }
        mf_owned = true;
        return FM_OK;
    }

    FmStatus check_thread() const noexcept {
        if (owner_thread_id != GetCurrentThreadId()) {
            return fail(FM_ERR_WRONG_THREAD, RPC_E_WRONG_THREAD);
        }
        return FM_OK;
    }

    FmStatus configure_streams() noexcept {
        // Deselect all streams first, then enable only the first video and
        // first audio streams after validating their native media types.
        const HRESULT hr_desel = reader->SetStreamSelection(kStreamAll, FALSE);
        if (FAILED(hr_desel)) {
            return fail_hr(hr_desel, FM_ERR_MF);
        }

        // Probe container duration (optional on live / headerless sources).
        {
            PropVarGuard dur_var;
            if (SUCCEEDED(reader->GetPresentationAttribute(
                    kStreamMediaSource, MF_PD_DURATION, &dur_var.value))) {
                if (dur_var.value.vt == VT_UI8) {
                    duration_secs = static_cast<double>(dur_var.value.uhVal.QuadPart) / kHnsPerSecond;
                } else if (dur_var.value.vt == VT_I8 && dur_var.value.hVal.QuadPart > 0) {
                    duration_secs = static_cast<double>(dur_var.value.hVal.QuadPart) / kHnsPerSecond;
                }
            }
        }

        // Probe seekability from media source characteristics.
        {
            PropVarGuard char_var;
            if (SUCCEEDED(reader->GetPresentationAttribute(
                    kStreamMediaSource,
                    MF_SOURCE_READER_MEDIASOURCE_CHARACTERISTICS,
                    &char_var.value))) {
                if (char_var.value.vt == VT_UI4) {
                    seekable = (char_var.value.ulVal & MFMEDIASOURCE_CAN_SEEK) != 0;
                }
            }
        }

        // Configure video stream if present.
        ComPtr<IMFMediaType> native_video;
        const HRESULT hr_nv = reader->GetNativeMediaType(
            kStreamFirstVideo, 0, &native_video);
        if (SUCCEEDED(hr_nv) && native_video) {
            // Strictly validate native dimensions BEFORE creating any decoder
            // or color-conversion MFT on untrusted input.
            UINT32 native_w = 0;
            UINT32 native_h = 0;
            const HRESULT hr_nsize =
                MFGetAttributeSize(native_video.Get(), MF_MT_FRAME_SIZE, &native_w, &native_h);
            if (FAILED(hr_nsize)) {
                return fail_hr(hr_nsize, FM_ERR_BAD_MEDIA);
            }
            FmStatus dim_err = FM_OK;
            if (!validate_video_dimensions(native_w, native_h, &dim_err)) {
                return dim_err;
            }
            const double native_fps = extract_fps(native_video.Get());

            const HRESULT hr_vsel =
                reader->SetStreamSelection(kStreamFirstVideo, TRUE);
            if (FAILED(hr_vsel)) {
                return fail_hr(hr_vsel, FM_ERR_MF);
            }

            ComPtr<IMFMediaType> rgb32_type;
            HRESULT hr = dyn_MFCreateMediaType(&rgb32_type);
            if (FAILED(hr)) {
                return fail_hr(hr, FM_ERR_MF);
            }
            hr = rgb32_type->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video);
            if (FAILED(hr)) {
                return fail_hr(hr, FM_ERR_MF);
            }
            hr = rgb32_type->SetGUID(MF_MT_SUBTYPE, MFVideoFormat_RGB32);
            if (FAILED(hr)) {
                return fail_hr(hr, FM_ERR_MF);
            }

            hr = reader->SetCurrentMediaType(
                kStreamFirstVideo, nullptr, rgb32_type.Get());
            if (FAILED(hr)) {
                return fail_hr(hr, FM_ERR_DECODE);
            }

            ComPtr<IMFMediaType> cur_video;
            hr = reader->GetCurrentMediaType(kStreamFirstVideo, &cur_video);
            if (FAILED(hr)) {
                return fail_hr(hr, FM_ERR_MF);
            }

            const FmStatus geom_status = parse_video_geometry(cur_video.Get(), native_fps, &video);
            if (geom_status != FM_OK) {
                return geom_status;
            }
            has_video = true;
        }

        // Configure audio stream if present.
        ComPtr<IMFMediaType> native_audio;
        const HRESULT hr_na = reader->GetNativeMediaType(
            kStreamFirstAudio, 0, &native_audio);
        if (SUCCEEDED(hr_na) && native_audio) {
            UINT32 native_ch = 0;
            UINT32 native_sr = 0;
            UINT32 native_bits = 0;
            if (SUCCEEDED(native_audio->GetUINT32(MF_MT_AUDIO_NUM_CHANNELS, &native_ch)) &&
                SUCCEEDED(native_audio->GetUINT32(MF_MT_AUDIO_SAMPLES_PER_SECOND, &native_sr))) {
                FmStatus param_err = FM_OK;
                if (!validate_audio_params(native_ch, native_sr, &param_err)) {
                    return param_err;
                }
            }
            (void)native_audio->GetUINT32(MF_MT_AUDIO_BITS_PER_SAMPLE, &native_bits);

            const HRESULT hr_asel =
                reader->SetStreamSelection(kStreamFirstAudio, TRUE);
            if (FAILED(hr_asel)) {
                return fail_hr(hr_asel, FM_ERR_MF);
            }

            // Prefer 32-bit IEEE float PCM; fall back to 16-bit integer PCM
            // (and finally unconstrained PCM) if the codec cannot output float.
            ComPtr<IMFMediaType> float_type;
            HRESULT hr = dyn_MFCreateMediaType(&float_type);
            if (FAILED(hr)) {
                return fail_hr(hr, FM_ERR_MF);
            }
            hr = float_type->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Audio);
            if (SUCCEEDED(hr)) {
                hr = float_type->SetGUID(MF_MT_SUBTYPE, MFAudioFormat_Float);
            }
            if (SUCCEEDED(hr)) {
                hr = reader->SetCurrentMediaType(
                    kStreamFirstAudio, nullptr, float_type.Get());
            }

            if (FAILED(hr)) {
                ComPtr<IMFMediaType> pcm16_type;
                hr = dyn_MFCreateMediaType(&pcm16_type);
                if (SUCCEEDED(hr)) {
                    hr = pcm16_type->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Audio);
                }
                if (SUCCEEDED(hr)) {
                    hr = pcm16_type->SetGUID(MF_MT_SUBTYPE, MFAudioFormat_PCM);
                }
                if (SUCCEEDED(hr)) {
                    hr = pcm16_type->SetUINT32(MF_MT_AUDIO_BITS_PER_SAMPLE, 16u);
                }
                if (SUCCEEDED(hr)) {
                    hr = reader->SetCurrentMediaType(
                        kStreamFirstAudio, nullptr, pcm16_type.Get());
                }
            }

            if (FAILED(hr)) {
                ComPtr<IMFMediaType> pcm_any;
                hr = dyn_MFCreateMediaType(&pcm_any);
                if (SUCCEEDED(hr)) {
                    hr = pcm_any->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Audio);
                }
                if (SUCCEEDED(hr)) {
                    hr = pcm_any->SetGUID(MF_MT_SUBTYPE, MFAudioFormat_PCM);
                }
                if (SUCCEEDED(hr)) {
                    hr = reader->SetCurrentMediaType(
                        kStreamFirstAudio, nullptr, pcm_any.Get());
                }
            }

            if (FAILED(hr)) {
                return fail_hr(hr, FM_ERR_DECODE);
            }

            ComPtr<IMFMediaType> cur_audio;
            hr = reader->GetCurrentMediaType(kStreamFirstAudio, &cur_audio);
            if (FAILED(hr)) {
                return fail_hr(hr, FM_ERR_MF);
            }

            const FmStatus afmt_status = parse_audio_format(cur_audio.Get(), native_bits, &audio);
            if (afmt_status != FM_OK) {
                return afmt_status;
            }
            has_audio = true;
        }

        if (!has_video && !has_audio) {
            return fail(FM_ERR_UNSUPPORTED_FORMAT, MF_E_INVALIDSTREAMNUMBER);
        }
        return FM_OK;
    }

    FmStatus refresh_video_type() noexcept {
        ComPtr<IMFMediaType> cur_video;
        const HRESULT hr =
            reader->GetCurrentMediaType(kStreamFirstVideo, &cur_video);
        if (FAILED(hr)) {
            return fail_hr(hr, FM_ERR_MF);
        }
        return parse_video_geometry(cur_video.Get(), video.fps, &video);
    }

    FmStatus refresh_audio_type() noexcept {
        ComPtr<IMFMediaType> cur_audio;
        const HRESULT hr =
            reader->GetCurrentMediaType(kStreamFirstAudio, &cur_audio);
        if (FAILED(hr)) {
            return fail_hr(hr, FM_ERR_MF);
        }
        return parse_audio_format(cur_audio.Get(), audio.native_bits_per_sample, &audio);
    }
};

namespace {

FmStatus create_reader_attributes(ComPtr<IMFAttributes>* out) noexcept {
    ComPtr<IMFAttributes> attrs;
    HRESULT hr = dyn_MFCreateAttributes(&attrs, 2u);
    if (FAILED(hr)) {
        return fail_hr(hr, FM_ERR_MF);
    }
    // Enable the WMF Video Processor / Color Converter DSP so RGB32 output
    // works transparently for YUV, RGB24, and bottom-up frames.
    hr = attrs->SetUINT32(MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, TRUE);
    if (FAILED(hr)) {
        return fail_hr(hr, FM_ERR_MF);
    }
    hr = attrs->SetUINT32(MF_SOURCE_READER_DISABLE_DXVA, TRUE);
    if (FAILED(hr)) {
        return fail_hr(hr, FM_ERR_MF);
    }
    *out = std::move(attrs);
    return FM_OK;
}

FmStatus copy_video_sample_to_sink(
    const VideoGeometry& geom,
    IMFSample* sample,
    double pts_secs,
    double dur_secs,
    FmVideoSinkFn sink,
    void* user_data) noexcept {
    DWORD buffer_count = 0;
    HRESULT hr = sample->GetBufferCount(&buffer_count);
    if (FAILED(hr) || buffer_count == 0) {
        return fail_hr(FAILED(hr) ? hr : MF_E_INVALID_STREAM_DATA, FM_ERR_DECODE);
    }

    ComPtr<IMFMediaBuffer> media_buf;
    if (buffer_count == 1u) {
        hr = sample->GetBufferByIndex(0u, &media_buf);
    } else {
        hr = sample->ConvertToContiguousBuffer(&media_buf);
    }
    if (FAILED(hr) || !media_buf) {
        return fail_hr(FAILED(hr) ? hr : E_UNEXPECTED, FM_ERR_DECODE);
    }

    const uint32_t out_w = geom.crop_width;
    const uint32_t out_h = geom.crop_height;
    const size_t required_rgba = static_cast<size_t>(out_w) * static_cast<size_t>(out_h) * 4u;
    const size_t full_row_bytes = static_cast<size_t>(geom.frame_width) * 4u;

    // Prefer IMF2DBuffer2 so we get exact scanline0, signed pitch (handling
    // bottom-up vs top-down frames natively), and explicit buffer bounds.
    ComPtr<IMF2DBuffer2> buf2d;
    if (SUCCEEDED(media_buf.As(&buf2d)) && buf2d) {
        Buffer2DLock lock;
        if (SUCCEEDED(lock.lock(buf2d.Get()))) {
            const int64_t pitch = static_cast<int64_t>(lock.pitch);
            const uint64_t abs_pitch =
                static_cast<uint64_t>(pitch < 0 ? -pitch : pitch);
            if (!lock.scanline0 || !lock.buf_start || abs_pitch < full_row_bytes) {
                return fail(FM_ERR_BAD_MEDIA, MF_E_INVALID_STREAM_DATA);
            }

            const uintptr_t start = reinterpret_cast<uintptr_t>(lock.buf_start);
            const uintptr_t end = start + static_cast<uintptr_t>(lock.buf_len);
            if (end < start) {
                return fail(FM_ERR_BAD_MEDIA, MF_E_INVALID_STREAM_DATA);
            }

            const uintptr_t s0 = reinterpret_cast<uintptr_t>(lock.scanline0);
            const uint64_t span =
                static_cast<uint64_t>(geom.frame_height - 1u) * abs_pitch;
            uintptr_t s_last = 0;
            if (pitch >= 0) {
                if (span > static_cast<uint64_t>(std::numeric_limits<uintptr_t>::max() - s0)) {
                    return fail(FM_ERR_BAD_MEDIA, MF_E_INVALID_STREAM_DATA);
                }
                s_last = s0 + static_cast<uintptr_t>(span);
            } else {
                if (span > static_cast<uint64_t>(s0)) {
                    return fail(FM_ERR_BAD_MEDIA, MF_E_INVALID_STREAM_DATA);
                }
                s_last = s0 - static_cast<uintptr_t>(span);
            }

            if (s0 < start || s0 > end || (end - s0) < full_row_bytes ||
                s_last < start || s_last > end || (end - s_last) < full_row_bytes) {
                return fail(FM_ERR_BAD_MEDIA, MF_E_INVALID_STREAM_DATA);
            }

            uint8_t* dst = nullptr;
            size_t dst_cap = 0;
            const FmStatus sink_status =
                sink(user_data, out_w, out_h, pts_secs, dur_secs, &dst, &dst_cap);
            if (sink_status != FM_OK) {
                return sink_status;
            }
            if (!dst || dst_cap < required_rgba) {
                return fail(FM_ERR_INTERNAL, E_INVALIDARG);
            }

            const ptrdiff_t row_step = static_cast<ptrdiff_t>(pitch);
            const ptrdiff_t crop_x_bytes = static_cast<ptrdiff_t>(geom.crop_x) * 4;
            for (uint32_t y = 0; y < out_h; ++y) {
                const uint32_t src_y = geom.crop_y + y;
                const uint8_t* src_row =
                    lock.scanline0 + static_cast<ptrdiff_t>(src_y) * row_step + crop_x_bytes;
                uint8_t* dst_row = dst + static_cast<size_t>(y) * static_cast<size_t>(out_w) * 4u;
                copy_bgrx_row_to_rgba(src_row, dst_row, out_w);
            }
            return FM_OK;
        }
    }

    // Contiguous 1D IMFMediaBuffer fallback using MF_MT_DEFAULT_STRIDE sign.
    MediaBufferLock lock;
    hr = lock.lock(media_buf.Get());
    if (FAILED(hr) || !lock.data) {
        return fail_hr(FAILED(hr) ? hr : E_UNEXPECTED, FM_ERR_DECODE);
    }

    const int64_t raw_stride = static_cast<int64_t>(geom.default_stride);
    const bool bottom_up = raw_stride < 0;
    size_t abs_stride = static_cast<size_t>(bottom_up ? -raw_stride : raw_stride);
    if (abs_stride < full_row_bytes) {
        abs_stride = full_row_bytes;
    }

    const uint64_t needed =
        static_cast<uint64_t>(abs_stride) * static_cast<uint64_t>(geom.frame_height - 1u) +
        static_cast<uint64_t>(full_row_bytes);
    if (static_cast<uint64_t>(lock.cur_len) < needed) {
        return fail(FM_ERR_BAD_MEDIA, MF_E_INVALID_STREAM_DATA);
    }

    uint8_t* dst = nullptr;
    size_t dst_cap = 0;
    const FmStatus sink_status =
        sink(user_data, out_w, out_h, pts_secs, dur_secs, &dst, &dst_cap);
    if (sink_status != FM_OK) {
        return sink_status;
    }
    if (!dst || dst_cap < required_rgba) {
        return fail(FM_ERR_INTERNAL, E_INVALIDARG);
    }

    const size_t crop_x_bytes = static_cast<size_t>(geom.crop_x) * 4u;
    for (uint32_t y = 0; y < out_h; ++y) {
        const uint32_t visual_y = geom.crop_y + y;
        const uint32_t mem_row = bottom_up ? (geom.frame_height - 1u - visual_y) : visual_y;
        const uint8_t* src_row = lock.data + static_cast<size_t>(mem_row) * abs_stride + crop_x_bytes;
        uint8_t* dst_row = dst + static_cast<size_t>(y) * static_cast<size_t>(out_w) * 4u;
        copy_bgrx_row_to_rgba(src_row, dst_row, out_w);
    }
    return FM_OK;
}

FmStatus copy_audio_sample_to_sink(
    const AudioFormat& fmt,
    IMFSample* sample,
    double pts_secs,
    double dur_secs,
    FmAudioSinkFn sink,
    void* user_data) noexcept {
    ComPtr<IMFMediaBuffer> media_buf;
    HRESULT hr = sample->ConvertToContiguousBuffer(&media_buf);
    if (FAILED(hr) || !media_buf) {
        return fail_hr(FAILED(hr) ? hr : E_UNEXPECTED, FM_ERR_DECODE);
    }

    MediaBufferLock lock;
    hr = lock.lock(media_buf.Get());
    if (FAILED(hr) || !lock.data) {
        return fail_hr(FAILED(hr) ? hr : E_UNEXPECTED, FM_ERR_DECODE);
    }

    const size_t bytes_per_sample = static_cast<size_t>(fmt.bits_per_sample / 8u);
    if (bytes_per_sample == 0u || fmt.channels == 0u) {
        return fail(FM_ERR_BAD_MEDIA, MF_E_INVALIDMEDIATYPE);
    }

    const size_t frame_bytes = bytes_per_sample * static_cast<size_t>(fmt.channels);
    const size_t frame_count = static_cast<size_t>(lock.cur_len) / frame_bytes;
    const size_t sample_count = frame_count * static_cast<size_t>(fmt.channels);
    if (sample_count > FM_MAX_AUDIO_CHUNK_SAMPLES) {
        return fail(FM_ERR_TOO_LARGE, E_INVALIDARG);
    }

    double final_dur = dur_secs;
    if (final_dur <= 0.0 && fmt.sample_rate > 0u) {
        final_dur = static_cast<double>(frame_count) / static_cast<double>(fmt.sample_rate);
    }

    float* dst = nullptr;
    size_t dst_cap = 0;
    const FmStatus sink_status = sink(
        user_data,
        fmt.sample_rate,
        fmt.channels,
        sample_count,
        pts_secs,
        final_dur,
        &dst,
        &dst_cap);
    if (sink_status != FM_OK) {
        return sink_status;
    }
    if (sample_count == 0u) {
        return FM_OK;
    }
    if (!dst || dst_cap < sample_count) {
        return fail(FM_ERR_INTERNAL, E_INVALIDARG);
    }

    if (fmt.is_float && fmt.bits_per_sample == 32u) {
        std::memcpy(dst, lock.data, sample_count * sizeof(float));
        return FM_OK;
    }

    if (fmt.bits_per_sample == 16u) {
        for (size_t i = 0; i < sample_count; ++i) {
            int16_t raw = 0;
            std::memcpy(&raw, lock.data + i * 2u, sizeof(raw));
            dst[i] = static_cast<float>(raw) / 32768.0f;
        }
        return FM_OK;
    }

    if (fmt.bits_per_sample == 8u) {
        for (size_t i = 0; i < sample_count; ++i) {
            dst[i] = (static_cast<float>(lock.data[i]) - 128.0f) / 128.0f;
        }
        return FM_OK;
    }

    if (fmt.bits_per_sample == 24u) {
        for (size_t i = 0; i < sample_count; ++i) {
            const uint8_t* p = lock.data + i * 3u;
            int32_t v = static_cast<int32_t>(
                (static_cast<uint32_t>(p[0])) |
                (static_cast<uint32_t>(p[1]) << 8u) |
                (static_cast<uint32_t>(p[2]) << 16u));
            if ((v & 0x00800000) != 0) {
                v |= static_cast<int32_t>(0xFF000000u);
            }
            dst[i] = static_cast<float>(v) / 8388608.0f;
        }
        return FM_OK;
    }

    if (fmt.bits_per_sample == 32u) {
        for (size_t i = 0; i < sample_count; ++i) {
            int32_t raw = 0;
            std::memcpy(&raw, lock.data + i * 4u, sizeof(raw));
            dst[i] = static_cast<float>(static_cast<double>(raw) / 2147483648.0);
        }
        return FM_OK;
    }

    return fail(FM_ERR_UNSUPPORTED_FORMAT, MF_E_INVALIDMEDIATYPE);
}

}  // namespace

namespace fm_detail {

void set_last_hresult(HRESULT hr) noexcept {
    t_last_hresult = hr;
}

}  // namespace fm_detail

extern "C" int32_t fm_last_hresult(void) {
    return static_cast<int32_t>(t_last_hresult);
}

extern "C" FmStatus fm_decoder_open_memory(
    const uint8_t* bytes,
    size_t len,
    const uint16_t* content_type,
    const uint16_t* origin_name,
    FmDecoder** out) {
    return guarded([&]() -> FmStatus {
        if (!out) {
            return fail(FM_ERR_INVALID_ARG, E_INVALIDARG);
        }
        *out = nullptr;
        if (!bytes || len == 0u) {
            return fail(FM_ERR_INVALID_ARG, E_INVALIDARG);
        }
        if (len > kMaxMemoryBytes) {
            return fail(FM_ERR_TOO_LARGE, E_INVALIDARG);
        }

        auto decoder = std::make_unique<FmDecoder>();
        const FmStatus rt_status = decoder->init_runtime();
        if (rt_status != FM_OK) {
            return rt_status;
        }

        IStream* raw_stream = dyn_SHCreateMemStream(bytes, static_cast<UINT>(len));
        if (!raw_stream) {
            return fail(FM_ERR_OUT_OF_MEMORY, E_OUTOFMEMORY);
        }
        decoder->mem_stream.Attach(raw_stream);

        HRESULT hr = dyn_MFCreateMFByteStreamOnStream(
            decoder->mem_stream.Get(), &decoder->byte_stream);
        if (FAILED(hr)) {
            return fail_hr(hr, FM_ERR_MF);
        }

        // Attach MIME content-type and synthetic filename extension hints so
        // WMF's Source Resolver selects the right byte-stream handler.
        ComPtr<IMFAttributes> bs_attrs;
        if (SUCCEEDED(decoder->byte_stream.As(&bs_attrs)) && bs_attrs) {
            if (content_type && content_type[0] != 0u) {
                (void)bs_attrs->SetString(
                    MF_BYTESTREAM_CONTENT_TYPE,
                    reinterpret_cast<LPCWSTR>(content_type));
            }
            if (origin_name && origin_name[0] != 0u) {
                (void)bs_attrs->SetString(
                    MF_BYTESTREAM_ORIGIN_NAME,
                    reinterpret_cast<LPCWSTR>(origin_name));
            }
        }

        ComPtr<IMFAttributes> reader_attrs;
        const FmStatus attr_status = create_reader_attributes(&reader_attrs);
        if (attr_status != FM_OK) {
            return attr_status;
        }

        hr = dyn_MFCreateSourceReaderFromByteStream(
            decoder->byte_stream.Get(), reader_attrs.Get(), &decoder->reader);
        if (FAILED(hr)) {
            return fail_hr(hr, FM_ERR_BAD_MEDIA);
        }

        const FmStatus cfg_status = decoder->configure_streams();
        if (cfg_status != FM_OK) {
            return cfg_status;
        }

        *out = decoder.release();
        return FM_OK;
    });
}

extern "C" FmStatus fm_decoder_open_file(const uint16_t* path, FmDecoder** out) {
    return guarded([&]() -> FmStatus {
        if (!out) {
            return fail(FM_ERR_INVALID_ARG, E_INVALIDARG);
        }
        *out = nullptr;
        if (!path || path[0] == 0u) {
            return fail(FM_ERR_INVALID_ARG, E_INVALIDARG);
        }

        auto decoder = std::make_unique<FmDecoder>();
        const FmStatus rt_status = decoder->init_runtime();
        if (rt_status != FM_OK) {
            return rt_status;
        }

        ComPtr<IMFAttributes> reader_attrs;
        const FmStatus attr_status = create_reader_attributes(&reader_attrs);
        if (attr_status != FM_OK) {
            return attr_status;
        }

        const HRESULT hr = dyn_MFCreateSourceReaderFromURL(
            reinterpret_cast<LPCWSTR>(path), reader_attrs.Get(), &decoder->reader);
        if (FAILED(hr)) {
            return fail_hr(hr, FM_ERR_BAD_MEDIA);
        }

        const FmStatus cfg_status = decoder->configure_streams();
        if (cfg_status != FM_OK) {
            return cfg_status;
        }

        *out = decoder.release();
        return FM_OK;
    });
}

extern "C" void fm_decoder_destroy(FmDecoder* decoder) {
    delete decoder;
}

extern "C" FmStatus fm_decoder_probe(const FmDecoder* decoder, FmProbe* out) {
    return guarded([&]() -> FmStatus {
        if (!decoder || !out) {
            return fail(FM_ERR_INVALID_ARG, E_INVALIDARG);
        }
        const FmStatus th = decoder->check_thread();
        if (th != FM_OK) {
            return th;
        }

        FmProbe info{};
        info.duration_secs = decoder->duration_secs;
        info.fps = decoder->has_video ? decoder->video.fps : 0.0;
        info.video_width = decoder->has_video ? decoder->video.crop_width : 0u;
        info.video_height = decoder->has_video ? decoder->video.crop_height : 0u;
        info.audio_channels = decoder->has_audio ? decoder->audio.channels : 0u;
        info.audio_sample_rate = decoder->has_audio ? decoder->audio.sample_rate : 0u;
        info.audio_bits_per_sample =
            decoder->has_audio ? decoder->audio.native_bits_per_sample : 0u;
        info.has_video = decoder->has_video ? 1u : 0u;
        info.has_audio = decoder->has_audio ? 1u : 0u;
        info.seekable = decoder->seekable ? 1u : 0u;
        info.reserved = 0u;

        *out = info;
        return FM_OK;
    });
}

extern "C" FmStatus fm_decoder_read_video(
    FmDecoder* decoder,
    FmVideoSinkFn sink,
    void* user_data) {
    return guarded([&]() -> FmStatus {
        if (!decoder || !sink) {
            return fail(FM_ERR_INVALID_ARG, E_INVALIDARG);
        }
        const FmStatus th = decoder->check_thread();
        if (th != FM_OK) {
            return th;
        }
        if (!decoder->has_video) {
            return FM_EOF;
        }

        for (int attempt = 0; attempt < kMaxEmptyReads; ++attempt) {
            DWORD actual_stream = 0;
            DWORD flags = 0;
            LONGLONG timestamp = 0;
            ComPtr<IMFSample> sample;

            const HRESULT hr = decoder->reader->ReadSample(
                kStreamFirstVideo,
                0u,
                &actual_stream,
                &flags,
                &timestamp,
                &sample);
            if (FAILED(hr)) {
                return fail_hr(hr, FM_ERR_DECODE);
            }

            if ((flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED) != 0u) {
                const FmStatus ref_status = decoder->refresh_video_type();
                if (ref_status != FM_OK) {
                    return ref_status;
                }
            }

            if (sample) {
                LONGLONG sample_dur = 0;
                double dur_secs = 0.0;
                if (SUCCEEDED(sample->GetSampleDuration(&sample_dur)) && sample_dur > 0) {
                    dur_secs = hns_to_secs(sample_dur);
                } else if (decoder->video.fps > 0.0) {
                    dur_secs = 1.0 / decoder->video.fps;
                }
                return copy_video_sample_to_sink(
                    decoder->video,
                    sample.Get(),
                    hns_to_secs(timestamp),
                    dur_secs,
                    sink,
                    user_data);
            }

            if ((flags & MF_SOURCE_READERF_ENDOFSTREAM) != 0u) {
                return FM_EOF;
            }
            if ((flags & MF_SOURCE_READERF_ERROR) != 0u) {
                return fail(FM_ERR_DECODE, E_FAIL);
            }
        }

        return fail(FM_ERR_BAD_MEDIA, MF_E_INVALID_STREAM_DATA);
    });
}

extern "C" FmStatus fm_decoder_read_audio(
    FmDecoder* decoder,
    FmAudioSinkFn sink,
    void* user_data) {
    return guarded([&]() -> FmStatus {
        if (!decoder || !sink) {
            return fail(FM_ERR_INVALID_ARG, E_INVALIDARG);
        }
        const FmStatus th = decoder->check_thread();
        if (th != FM_OK) {
            return th;
        }
        if (!decoder->has_audio) {
            return FM_EOF;
        }

        for (int attempt = 0; attempt < kMaxEmptyReads; ++attempt) {
            DWORD actual_stream = 0;
            DWORD flags = 0;
            LONGLONG timestamp = 0;
            ComPtr<IMFSample> sample;

            const HRESULT hr = decoder->reader->ReadSample(
                kStreamFirstAudio,
                0u,
                &actual_stream,
                &flags,
                &timestamp,
                &sample);
            if (FAILED(hr)) {
                return fail_hr(hr, FM_ERR_DECODE);
            }

            if ((flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED) != 0u) {
                const FmStatus ref_status = decoder->refresh_audio_type();
                if (ref_status != FM_OK) {
                    return ref_status;
                }
            }

            if (sample) {
                LONGLONG sample_dur = 0;
                double dur_secs = 0.0;
                if (SUCCEEDED(sample->GetSampleDuration(&sample_dur)) && sample_dur > 0) {
                    dur_secs = hns_to_secs(sample_dur);
                }
                return copy_audio_sample_to_sink(
                    decoder->audio,
                    sample.Get(),
                    hns_to_secs(timestamp),
                    dur_secs,
                    sink,
                    user_data);
            }

            if ((flags & MF_SOURCE_READERF_ENDOFSTREAM) != 0u) {
                return FM_EOF;
            }
            if ((flags & MF_SOURCE_READERF_ERROR) != 0u) {
                return fail(FM_ERR_DECODE, E_FAIL);
            }
        }

        return fail(FM_ERR_BAD_MEDIA, MF_E_INVALID_STREAM_DATA);
    });
}

extern "C" FmStatus fm_decoder_seek(FmDecoder* decoder, double secs) {
    return guarded([&]() -> FmStatus {
        if (!decoder || !std::isfinite(secs)) {
            return fail(FM_ERR_INVALID_ARG, E_INVALIDARG);
        }
        const FmStatus th = decoder->check_thread();
        if (th != FM_OK) {
            return th;
        }

        double clamped = secs < 0.0 ? 0.0 : secs;
        if (decoder->duration_secs > 0.0 && clamped > decoder->duration_secs) {
            clamped = decoder->duration_secs;
        }

        const double scaled = clamped * kHnsPerSecond;
        const LONGLONG pos_hns =
            scaled >= static_cast<double>(std::numeric_limits<LONGLONG>::max())
                ? std::numeric_limits<LONGLONG>::max()
                : static_cast<LONGLONG>(std::llround(scaled));

        // Flush buffered decoder samples before repositioning.
        (void)decoder->reader->Flush(kStreamAll);

        PropVarGuard pos;
        pos.value.vt = VT_I8;
        pos.value.hVal.QuadPart = pos_hns < 0 ? 0 : pos_hns;

        const HRESULT hr = decoder->reader->SetCurrentPosition(GUID_NULL, pos.value);
        if (FAILED(hr)) {
            if (hr == MF_E_INVALIDREQUEST || hr == E_NOTIMPL || !decoder->seekable) {
                return fail(FM_ERR_NOT_SEEKABLE, hr);
            }
            return fail_hr(hr, FM_ERR_MF);
        }
        return FM_OK;
    });
}
