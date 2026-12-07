// C ABI between the Rust wrapper (`src/ffi.rs`) and the C++ Windows Media
// Foundation backend (`native/wmf.cpp`).
#pragma once

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct FmDecoder FmDecoder;
typedef struct FmAudioOutput FmAudioOutput;

typedef int32_t FmStatus;

// Status codes returned by every FFI entry point.
enum {
    FM_OK = 0,
    FM_EOF = 1,
    FM_ERR_INVALID_ARG = 2,
    FM_ERR_OUT_OF_MEMORY = 3,
    FM_ERR_COM = 4,
    FM_ERR_MF = 5,
    FM_ERR_UNSUPPORTED_FORMAT = 6,
    FM_ERR_BAD_MEDIA = 7,
    FM_ERR_TOO_LARGE = 8,
    FM_ERR_DECODE = 9,
    FM_ERR_NOT_SEEKABLE = 10,
    FM_ERR_IO = 11,
    FM_ERR_WRONG_THREAD = 12,
    FM_ERR_INTERNAL = 13,
    FM_ERR_AUDIO_UNAVAILABLE = 14,
};

// Hard upper bounds enforced inside the native layer before allocating or
// configuring decoders or audio outputs on untrusted media.
enum {
    FM_MAX_VIDEO_WIDTH = 4096,
    FM_MAX_VIDEO_HEIGHT = 4096,
    FM_MAX_AUDIO_CHANNELS = 32,
    FM_MAX_AUDIO_SAMPLE_RATE = 384000,
    FM_MAX_AUDIO_CHUNK_SAMPLES = 4 * 1024 * 1024,
    FM_MIN_AUDIO_OUT_SAMPLE_RATE = 8000,
    FM_MAX_AUDIO_OUT_SAMPLE_RATE = 384000,
    FM_MAX_AUDIO_OUT_CHANNELS = 8,
};

typedef struct FmProbe {
    double duration_secs;
    double fps;
    uint32_t video_width;
    uint32_t video_height;
    uint32_t audio_channels;
    uint32_t audio_sample_rate;
    uint32_t audio_bits_per_sample;
    uint8_t has_video;
    uint8_t has_audio;
    uint8_t seekable;
    uint8_t reserved;
} FmProbe;

// Callback invoked once per decoded video frame to obtain a Rust-owned RGBA8
// destination buffer of at least `width * height * 4` bytes. Returning non-zero
// aborts the copy and propagates that status back to the caller.
typedef FmStatus (*FmVideoSinkFn)(
    void* user_data,
    uint32_t width,
    uint32_t height,
    double pts_secs,
    double duration_secs,
    uint8_t** out_rgba_buf,
    size_t* out_rgba_cap);

// Callback invoked once per decoded audio chunk to obtain a Rust-owned f32 PCM
// destination buffer of at least `sample_count` floats.
typedef FmStatus (*FmAudioSinkFn)(
    void* user_data,
    uint32_t sample_rate,
    uint32_t channels,
    size_t sample_count,
    double pts_secs,
    double duration_secs,
    float** out_samples_buf,
    size_t* out_samples_cap);

// Thread-local HRESULT recorded by the most recent failing native call.
int32_t fm_last_hresult(void);

// Opens media from an in-memory buffer. `content_type` and `origin_name` are
// optional NUL-terminated UTF-16 hints passed to the WMF Source Resolver.
// `bytes` is copied into an internal SHCreateMemStream and does not need to
// outlive this call.
FmStatus fm_decoder_open_memory(
    const uint8_t* bytes,
    size_t len,
    const uint16_t* content_type,
    const uint16_t* origin_name,
    FmDecoder** out);

// Opens media from a NUL-terminated UTF-16 filesystem path.
FmStatus fm_decoder_open_file(const uint16_t* path, FmDecoder** out);

// Releases all WMF/COM resources owned by `decoder`. Safe to call with NULL.
void fm_decoder_destroy(FmDecoder* decoder);

// Writes probed stream metadata into `out`.
FmStatus fm_decoder_probe(const FmDecoder* decoder, FmProbe* out);

// Decodes the next video frame as top-down RGBA8 (alpha = 0xFF) into the
// buffer returned by `sink`. Returns `FM_EOF` when the video stream ends.
FmStatus fm_decoder_read_video(
    FmDecoder* decoder,
    FmVideoSinkFn sink,
    void* user_data);

// Decodes the next audio chunk as interleaved 32-bit IEEE float PCM into the
// buffer returned by `sink`. Returns `FM_EOF` when the audio stream ends.
FmStatus fm_decoder_read_audio(
    FmDecoder* decoder,
    FmAudioSinkFn sink,
    void* user_data);

// Seeks the source reader to `secs` (in seconds), flushing buffered state.
FmStatus fm_decoder_seek(FmDecoder* decoder, double secs);

// ---------------------------------------------------------------------------
// Native Windows WASAPI Audio Output (`native/wasapi.cpp`)
// ---------------------------------------------------------------------------

// Opens the default Windows audio render endpoint in shared mode using
// 32-bit IEEE float PCM with `AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM`.
// Returns `FM_ERR_AUDIO_UNAVAILABLE` when no output endpoint exists or access
// is denied (e.g. headless host or AppContainer sandbox).
FmStatus fm_audio_output_open(
    uint32_t sample_rate,
    uint16_t channels,
    FmAudioOutput** out);

// Stops playback (if running) and releases all WASAPI/COM resources. Safe with NULL.
void fm_audio_output_destroy(FmAudioOutput* out);

// Starts the WASAPI audio stream (idempotent if already started).
FmStatus fm_audio_output_start(FmAudioOutput* out);

// Stops the WASAPI audio stream (idempotent if already stopped).
FmStatus fm_audio_output_stop(FmAudioOutput* out);

// Stops if running, flushes all queued audio frames via `IAudioClient::Reset`,
// and restores running state if previously started.
FmStatus fm_audio_output_reset(FmAudioOutput* out);

// Sets session volume in `[0.0, 1.0]` and mute state via `ISimpleAudioVolume`.
FmStatus fm_audio_output_set_volume(
    FmAudioOutput* out,
    float volume,
    uint8_t muted);

// Returns the total allocated WASAPI render buffer capacity in frames.
FmStatus fm_audio_output_buffer_size(
    const FmAudioOutput* out,
    uint32_t* out_frames);

// Returns the number of currently queued frames (`IAudioClient::GetCurrentPadding`).
FmStatus fm_audio_output_buffered_frames(
    const FmAudioOutput* out,
    uint32_t* out_frames);

// Returns the number of writable frames (`buffer_size - current_padding`).
FmStatus fm_audio_output_available_frames(
    const FmAudioOutput* out,
    uint32_t* out_frames);

// Writes up to `frame_count` interleaved 32-bit float frames without blocking.
// Sanitizes non-finite (NaN/Inf) samples to 0.0 and clamps to `[-1.0, 1.0]`.
FmStatus fm_audio_output_write_frames(
    FmAudioOutput* out,
    const float* interleaved_samples,
    size_t frame_count,
    size_t* out_frames_written);

#ifdef __cplusplus
}
#endif
