// Thin RAII Windows WASAPI audio render backend for `feather-media`.
//
// Owns:
// - Per-instance COM initialization (`COINIT_MULTITHREADED`, gracefully
//   tolerating `RPC_E_CHANGED_MODE` when created on an STA thread).
// - Shared-mode `IAudioClient` initialized with 32-bit IEEE float PCM and
//   `AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY`
//   so Windows natively resamples and channel-mixes any supported stream.
// - Non-blocking `IAudioRenderClient` frame writes with NaN/Inf sanitization
//   and `[-1.0, 1.0]` clamping so corrupt streams never blast speakers.
// - Clean `FM_ERR_AUDIO_UNAVAILABLE` reporting when no audio endpoint exists,
//   the Windows Audio service is stopped, a device is invalidated, or access
//   is denied inside a sandbox.

#include "feather_media.h"
#include "fm_internal.h"

#include <windows.h>
#include <objbase.h>
#include <mmreg.h>
#include <mmdeviceapi.h>
#include <audioclient.h>
#include <wrl/client.h>

#include <algorithm>
#include <cmath>
#include <cstdint>
#include <memory>
#include <new>

#ifndef AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
#define AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM 0x80000000u
#endif

#ifndef AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY
#define AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY 0x08000000u
#endif

using Microsoft::WRL::ComPtr;

namespace {

// ~100 ms shared-mode WASAPI render buffer in 100-nanosecond units.
constexpr REFERENCE_TIME kBufferDurationHns = 100LL * 10000LL;

// Official `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT` GUID
// `{00000003-0000-0010-8000-00AA00389B71}` declared inline so we do not depend
// on `ksguid.lib` or `initguid.h`.
constexpr GUID kSubFormatIeeeFloat = {
    0x00000003u,
    0x0000u,
    0x0010u,
    {0x80u, 0x00u, 0x00u, 0xAAu, 0x00u, 0x38u, 0x9Bu, 0x71u},
};

FmStatus fail(FmStatus status, HRESULT hr) noexcept {
    fm_detail::set_last_hresult(hr);
    return status;
}

FmStatus fail_wasapi_hr(HRESULT hr, FmStatus fallback) noexcept {
    if (hr == E_OUTOFMEMORY) {
        return fail(FM_ERR_OUT_OF_MEMORY, hr);
    }
    if (hr == AUDCLNT_E_UNSUPPORTED_FORMAT) {
        return fail(FM_ERR_UNSUPPORTED_FORMAT, hr);
    }
    if (hr == HRESULT_FROM_WIN32(ERROR_NOT_FOUND) ||
        hr == E_ACCESSDENIED ||
        hr == HRESULT_FROM_WIN32(ERROR_ACCESS_DENIED) ||
        hr == AUDCLNT_E_DEVICE_INVALIDATED ||
        hr == AUDCLNT_E_ENDPOINT_CREATE_FAILED ||
        hr == AUDCLNT_E_SERVICE_NOT_RUNNING ||
        hr == AUDCLNT_E_NOT_INITIALIZED ||
        hr == REGDB_E_CLASSNOTREG ||
        hr == CO_E_SERVER_EXEC_FAILURE ||
        hr == HRESULT_FROM_WIN32(RPC_S_SERVER_UNAVAILABLE)
#ifdef AUDCLNT_E_RESOURCES_INVALIDATED
        || hr == AUDCLNT_E_RESOURCES_INVALIDATED
#endif
    ) {
        return fail(FM_ERR_AUDIO_UNAVAILABLE, hr);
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

DWORD default_channel_mask(uint16_t channels) noexcept {
    switch (channels) {
        case 1u:
            return 0x00000004u;  // SPEAKER_FRONT_CENTER
        case 2u:
            return 0x00000003u;  // FL | FR
        case 3u:
            return 0x00000007u;  // FL | FR | FC
        case 4u:
            return 0x00000033u;  // FL | FR | BL | BR
        case 5u:
            return 0x00000037u;  // FL | FR | FC | BL | BR
        case 6u:
            return 0x0000003Fu;  // 5.1: FL | FR | FC | LFE | BL | BR
        case 7u:
            return 0x0000013Fu;  // 6.1: FL | FR | FC | LFE | BL | BR | BC
        case 8u:
            return 0x0000063Fu;  // 7.1: FL | FR | FC | LFE | BL | BR | SL | SR
        default:
            return 0u;
    }
}

void fill_wave_format_ex(uint32_t sample_rate, uint16_t channels, WAVEFORMATEX* out) noexcept {
    const WORD block_align = static_cast<WORD>(channels * 4u);
    out->wFormatTag = WAVE_FORMAT_IEEE_FLOAT;
    out->nChannels = channels;
    out->nSamplesPerSec = sample_rate;
    out->wBitsPerSample = 32u;
    out->nBlockAlign = block_align;
    out->nAvgBytesPerSec = sample_rate * static_cast<DWORD>(block_align);
    out->cbSize = 0u;
}

void fill_wave_format_extensible(
    uint32_t sample_rate,
    uint16_t channels,
    WAVEFORMATEXTENSIBLE* out) noexcept {
    const WORD block_align = static_cast<WORD>(channels * 4u);
    out->Format.wFormatTag = WAVE_FORMAT_EXTENSIBLE;
    out->Format.nChannels = channels;
    out->Format.nSamplesPerSec = sample_rate;
    out->Format.wBitsPerSample = 32u;
    out->Format.nBlockAlign = block_align;
    out->Format.nAvgBytesPerSec = sample_rate * static_cast<DWORD>(block_align);
    out->Format.cbSize =
        static_cast<WORD>(sizeof(WAVEFORMATEXTENSIBLE) - sizeof(WAVEFORMATEX));
    out->Samples.wValidBitsPerSample = 32u;
    out->dwChannelMask = default_channel_mask(channels);
    out->SubFormat = kSubFormatIeeeFloat;
}

float sanitize_sample(float sample) noexcept {
    if (!std::isfinite(sample)) {
        return 0.0f;
    }
    if (sample < -1.0f) {
        return -1.0f;
    }
    if (sample > 1.0f) {
        return 1.0f;
    }
    return sample;
}

}  // namespace

struct FmAudioOutput {
    DWORD owner_thread_id = 0;
    bool com_owned = false;
    bool started = false;

    uint32_t sample_rate = 0;
    uint16_t channels = 0;
    uint32_t buffer_frame_count = 0;

    // Released before `CoUninitialize()` in destructor.
    ComPtr<IMMDeviceEnumerator> enumerator;
    ComPtr<IMMDevice> device;
    ComPtr<IAudioClient> audio_client;
    ComPtr<IAudioRenderClient> render_client;
    ComPtr<ISimpleAudioVolume> simple_volume;

    FmAudioOutput() = default;
    FmAudioOutput(const FmAudioOutput&) = delete;
    FmAudioOutput& operator=(const FmAudioOutput&) = delete;

    ~FmAudioOutput() noexcept {
        if (started && audio_client) {
            (void)audio_client->Stop();
            started = false;
        }
        simple_volume.Reset();
        render_client.Reset();
        audio_client.Reset();
        device.Reset();
        enumerator.Reset();
        if (com_owned) {
            CoUninitialize();
            com_owned = false;
        }
    }

    FmStatus check_thread() const noexcept {
        if (owner_thread_id != GetCurrentThreadId()) {
            return fail(FM_ERR_WRONG_THREAD, RPC_E_WRONG_THREAD);
        }
        return FM_OK;
    }

    FmStatus init(uint32_t rate, uint16_t ch) noexcept {
        owner_thread_id = GetCurrentThreadId();
        sample_rate = rate;
        channels = ch;

        // Prefer MTA, while tolerating an already-initialized STA thread
        // (matching `FmDecoder` in `wmf.cpp`).
        const HRESULT hr_com = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
        if (FAILED(hr_com) && hr_com != RPC_E_CHANGED_MODE) {
            return fail(FM_ERR_COM, hr_com);
        }
        com_owned = SUCCEEDED(hr_com);

        HRESULT hr = CoCreateInstance(
            __uuidof(MMDeviceEnumerator),
            nullptr,
            CLSCTX_ALL,
            __uuidof(IMMDeviceEnumerator),
            reinterpret_cast<void**>(enumerator.GetAddressOf()));
        if (FAILED(hr) || !enumerator) {
            return fail_wasapi_hr(FAILED(hr) ? hr : E_UNEXPECTED, FM_ERR_AUDIO_UNAVAILABLE);
        }

        hr = enumerator->GetDefaultAudioEndpoint(eRender, eConsole, device.GetAddressOf());
        if (FAILED(hr) || !device) {
            return fail_wasapi_hr(FAILED(hr) ? hr : E_UNEXPECTED, FM_ERR_AUDIO_UNAVAILABLE);
        }

        const DWORD stream_flags = static_cast<DWORD>(
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY);

        auto try_initialize = [&](const WAVEFORMATEX* fmt) noexcept -> HRESULT {
            audio_client.Reset();
            HRESULT act_hr = device->Activate(
                __uuidof(IAudioClient),
                CLSCTX_ALL,
                nullptr,
                reinterpret_cast<void**>(audio_client.GetAddressOf()));
            if (FAILED(act_hr) || !audio_client) {
                return FAILED(act_hr) ? act_hr : E_UNEXPECTED;
            }
            return audio_client->Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                stream_flags,
                kBufferDurationHns,
                0,
                fmt,
                nullptr);
        };

        WAVEFORMATEXTENSIBLE wfext{};
        fill_wave_format_extensible(rate, ch, &wfext);

        if (ch <= 2u) {
            WAVEFORMATEX wfex{};
            fill_wave_format_ex(rate, ch, &wfex);
            hr = try_initialize(&wfex);
            if (hr == AUDCLNT_E_UNSUPPORTED_FORMAT || hr == E_INVALIDARG) {
                hr = try_initialize(&wfext.Format);
            }
        } else {
            hr = try_initialize(&wfext.Format);
        }

        if (FAILED(hr)) {
            return fail_wasapi_hr(hr, FM_ERR_AUDIO_UNAVAILABLE);
        }

        UINT32 frames = 0;
        hr = audio_client->GetBufferSize(&frames);
        if (FAILED(hr) || frames == 0u) {
            return fail_wasapi_hr(FAILED(hr) ? hr : E_UNEXPECTED, FM_ERR_AUDIO_UNAVAILABLE);
        }
        buffer_frame_count = frames;

        hr = audio_client->GetService(
            __uuidof(IAudioRenderClient),
            reinterpret_cast<void**>(render_client.GetAddressOf()));
        if (FAILED(hr) || !render_client) {
            return fail_wasapi_hr(FAILED(hr) ? hr : E_UNEXPECTED, FM_ERR_AUDIO_UNAVAILABLE);
        }

        hr = audio_client->GetService(
            __uuidof(ISimpleAudioVolume),
            reinterpret_cast<void**>(simple_volume.GetAddressOf()));
        if (FAILED(hr) || !simple_volume) {
            return fail_wasapi_hr(FAILED(hr) ? hr : E_UNEXPECTED, FM_ERR_AUDIO_UNAVAILABLE);
        }

        return FM_OK;
    }
};

extern "C" FmStatus fm_audio_output_open(
    uint32_t sample_rate,
    uint16_t channels,
    FmAudioOutput** out) {
    return guarded([&]() -> FmStatus {
        if (!out) {
            return fail(FM_ERR_INVALID_ARG, E_INVALIDARG);
        }
        *out = nullptr;
        if (sample_rate < FM_MIN_AUDIO_OUT_SAMPLE_RATE ||
            sample_rate > FM_MAX_AUDIO_OUT_SAMPLE_RATE ||
            channels == 0u ||
            channels > FM_MAX_AUDIO_OUT_CHANNELS) {
            return fail(FM_ERR_INVALID_ARG, E_INVALIDARG);
        }

        auto handle = std::make_unique<FmAudioOutput>();
        const FmStatus st = handle->init(sample_rate, channels);
        if (st != FM_OK) {
            return st;
        }
        *out = handle.release();
        return FM_OK;
    });
}

extern "C" void fm_audio_output_destroy(FmAudioOutput* out) {
    delete out;
}

extern "C" FmStatus fm_audio_output_start(FmAudioOutput* out) {
    return guarded([&]() -> FmStatus {
        if (!out || !out->audio_client) {
            return fail(FM_ERR_INVALID_ARG, E_INVALIDARG);
        }
        const FmStatus th = out->check_thread();
        if (th != FM_OK) {
            return th;
        }
        if (out->started) {
            return FM_OK;
        }
        const HRESULT hr = out->audio_client->Start();
        if (SUCCEEDED(hr) || hr == AUDCLNT_E_NOT_STOPPED) {
            out->started = true;
            return FM_OK;
        }
        return fail_wasapi_hr(hr, FM_ERR_INTERNAL);
    });
}

extern "C" FmStatus fm_audio_output_stop(FmAudioOutput* out) {
    return guarded([&]() -> FmStatus {
        if (!out || !out->audio_client) {
            return fail(FM_ERR_INVALID_ARG, E_INVALIDARG);
        }
        const FmStatus th = out->check_thread();
        if (th != FM_OK) {
            return th;
        }
        if (!out->started) {
            return FM_OK;
        }
        const HRESULT hr = out->audio_client->Stop();
        if (SUCCEEDED(hr) || hr == S_FALSE) {
            out->started = false;
            return FM_OK;
        }
        return fail_wasapi_hr(hr, FM_ERR_INTERNAL);
    });
}

extern "C" FmStatus fm_audio_output_reset(FmAudioOutput* out) {
    return guarded([&]() -> FmStatus {
        if (!out || !out->audio_client) {
            return fail(FM_ERR_INVALID_ARG, E_INVALIDARG);
        }
        const FmStatus th = out->check_thread();
        if (th != FM_OK) {
            return th;
        }

        const bool was_started = out->started;
        if (was_started) {
            const HRESULT stop_hr = out->audio_client->Stop();
            if (FAILED(stop_hr)) {
                return fail_wasapi_hr(stop_hr, FM_ERR_INTERNAL);
            }
            out->started = false;
        }

        const HRESULT reset_hr = out->audio_client->Reset();
        if (FAILED(reset_hr)) {
            return fail_wasapi_hr(reset_hr, FM_ERR_INTERNAL);
        }

        if (was_started) {
            const HRESULT start_hr = out->audio_client->Start();
            if (FAILED(start_hr) && start_hr != AUDCLNT_E_NOT_STOPPED) {
                return fail_wasapi_hr(start_hr, FM_ERR_INTERNAL);
            }
            out->started = true;
        }

        return FM_OK;
    });
}

extern "C" FmStatus fm_audio_output_set_volume(
    FmAudioOutput* out,
    float volume,
    uint8_t muted) {
    return guarded([&]() -> FmStatus {
        if (!out || !out->simple_volume) {
            return fail(FM_ERR_INVALID_ARG, E_INVALIDARG);
        }
        const FmStatus th = out->check_thread();
        if (th != FM_OK) {
            return th;
        }

        float clamped = 0.0f;
        if (std::isfinite(volume)) {
            clamped = std::clamp(volume, 0.0f, 1.0f);
        }

        const HRESULT hr_vol = out->simple_volume->SetMasterVolume(clamped, nullptr);
        if (FAILED(hr_vol)) {
            return fail_wasapi_hr(hr_vol, FM_ERR_INTERNAL);
        }

        const BOOL mute_flag = (muted != 0u || clamped <= 0.0f) ? TRUE : FALSE;
        const HRESULT hr_mute = out->simple_volume->SetMute(mute_flag, nullptr);
        if (FAILED(hr_mute)) {
            return fail_wasapi_hr(hr_mute, FM_ERR_INTERNAL);
        }

        return FM_OK;
    });
}

extern "C" FmStatus fm_audio_output_buffer_size(
    const FmAudioOutput* out,
    uint32_t* out_frames) {
    return guarded([&]() -> FmStatus {
        if (!out || !out_frames) {
            return fail(FM_ERR_INVALID_ARG, E_INVALIDARG);
        }
        const FmStatus th = out->check_thread();
        if (th != FM_OK) {
            return th;
        }
        *out_frames = out->buffer_frame_count;
        return FM_OK;
    });
}

extern "C" FmStatus fm_audio_output_buffered_frames(
    const FmAudioOutput* out,
    uint32_t* out_frames) {
    return guarded([&]() -> FmStatus {
        if (!out || !out->audio_client || !out_frames) {
            return fail(FM_ERR_INVALID_ARG, E_INVALIDARG);
        }
        const FmStatus th = out->check_thread();
        if (th != FM_OK) {
            return th;
        }

        UINT32 padding = 0;
        const HRESULT hr = out->audio_client->GetCurrentPadding(&padding);
        if (FAILED(hr)) {
            return fail_wasapi_hr(hr, FM_ERR_INTERNAL);
        }
        *out_frames = padding;
        return FM_OK;
    });
}

extern "C" FmStatus fm_audio_output_available_frames(
    const FmAudioOutput* out,
    uint32_t* out_frames) {
    return guarded([&]() -> FmStatus {
        if (!out || !out->audio_client || !out_frames) {
            return fail(FM_ERR_INVALID_ARG, E_INVALIDARG);
        }
        const FmStatus th = out->check_thread();
        if (th != FM_OK) {
            return th;
        }

        UINT32 padding = 0;
        const HRESULT hr = out->audio_client->GetCurrentPadding(&padding);
        if (FAILED(hr)) {
            return fail_wasapi_hr(hr, FM_ERR_INTERNAL);
        }
        *out_frames =
            padding >= out->buffer_frame_count ? 0u : (out->buffer_frame_count - padding);
        return FM_OK;
    });
}

extern "C" FmStatus fm_audio_output_write_frames(
    FmAudioOutput* out,
    const float* interleaved_samples,
    size_t frame_count,
    size_t* out_frames_written) {
    return guarded([&]() -> FmStatus {
        if (!out || !out->audio_client || !out->render_client || !out_frames_written) {
            return fail(FM_ERR_INVALID_ARG, E_INVALIDARG);
        }
        *out_frames_written = 0u;
        const FmStatus th = out->check_thread();
        if (th != FM_OK) {
            return th;
        }
        if (frame_count == 0u) {
            return FM_OK;
        }
        if (!interleaved_samples) {
            return fail(FM_ERR_INVALID_ARG, E_INVALIDARG);
        }

        UINT32 padding = 0;
        HRESULT hr = out->audio_client->GetCurrentPadding(&padding);
        if (FAILED(hr)) {
            return fail_wasapi_hr(hr, FM_ERR_INTERNAL);
        }
        const UINT32 available =
            padding >= out->buffer_frame_count ? 0u : (out->buffer_frame_count - padding);
        if (available == 0u) {
            return FM_OK;
        }

        const UINT32 to_write = static_cast<UINT32>(
            std::min<size_t>(frame_count, static_cast<size_t>(available)));
        if (to_write == 0u) {
            return FM_OK;
        }

        BYTE* raw_dst = nullptr;
        hr = out->render_client->GetBuffer(to_write, &raw_dst);
        if (FAILED(hr) || !raw_dst) {
            return fail_wasapi_hr(FAILED(hr) ? hr : E_UNEXPECTED, FM_ERR_INTERNAL);
        }

        float* dst = reinterpret_cast<float*>(raw_dst);
        const size_t sample_count =
            static_cast<size_t>(to_write) * static_cast<size_t>(out->channels);
        for (size_t i = 0; i < sample_count; ++i) {
            dst[i] = sanitize_sample(interleaved_samples[i]);
        }

        hr = out->render_client->ReleaseBuffer(to_write, 0u);
        if (FAILED(hr)) {
            return fail_wasapi_hr(hr, FM_ERR_INTERNAL);
        }

        *out_frames_written = static_cast<size_t>(to_write);
        return FM_OK;
    });
}
