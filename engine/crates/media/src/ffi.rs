//! Raw C FFI declarations matching `native/feather_media.h`.

use std::ffi::c_void;

#[repr(C)]
pub struct FmDecoder {
    _opaque: [u8; 0],
}

#[repr(C)]
pub struct FmAudioOutput {
    _opaque: [u8; 0],
}

pub type FmStatus = i32;

pub const FM_OK: FmStatus = 0;
pub const FM_EOF: FmStatus = 1;
pub const FM_ERR_INVALID_ARG: FmStatus = 2;
pub const FM_ERR_OUT_OF_MEMORY: FmStatus = 3;
pub const FM_ERR_COM: FmStatus = 4;
pub const FM_ERR_MF: FmStatus = 5;
pub const FM_ERR_UNSUPPORTED_FORMAT: FmStatus = 6;
pub const FM_ERR_BAD_MEDIA: FmStatus = 7;
pub const FM_ERR_TOO_LARGE: FmStatus = 8;
pub const FM_ERR_DECODE: FmStatus = 9;
pub const FM_ERR_NOT_SEEKABLE: FmStatus = 10;
pub const FM_ERR_IO: FmStatus = 11;
pub const FM_ERR_WRONG_THREAD: FmStatus = 12;
pub const FM_ERR_INTERNAL: FmStatus = 13;
pub const FM_ERR_AUDIO_UNAVAILABLE: FmStatus = 14;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FmProbe {
    pub duration_secs: f64,
    pub fps: f64,
    pub video_width: u32,
    pub video_height: u32,
    pub audio_channels: u32,
    pub audio_sample_rate: u32,
    pub audio_bits_per_sample: u32,
    pub has_video: u8,
    pub has_audio: u8,
    pub seekable: u8,
    pub reserved: u8,
}

pub type FmVideoSinkFn = unsafe extern "C" fn(
    user_data: *mut c_void,
    width: u32,
    height: u32,
    pts_secs: f64,
    duration_secs: f64,
    out_rgba_buf: *mut *mut u8,
    out_rgba_cap: *mut usize,
) -> FmStatus;

pub type FmAudioSinkFn = unsafe extern "C" fn(
    user_data: *mut c_void,
    sample_rate: u32,
    channels: u32,
    sample_count: usize,
    pts_secs: f64,
    duration_secs: f64,
    out_samples_buf: *mut *mut f32,
    out_samples_cap: *mut usize,
) -> FmStatus;

unsafe extern "C" {
    pub safe fn fm_last_hresult() -> i32;

    pub fn fm_decoder_open_memory(
        bytes: *const u8,
        len: usize,
        content_type: *const u16,
        origin_name: *const u16,
        out: *mut *mut FmDecoder,
    ) -> FmStatus;

    pub fn fm_decoder_open_file(path: *const u16, out: *mut *mut FmDecoder) -> FmStatus;

    pub fn fm_decoder_destroy(decoder: *mut FmDecoder);

    pub fn fm_decoder_probe(decoder: *const FmDecoder, out: *mut FmProbe) -> FmStatus;

    pub fn fm_decoder_read_video(
        decoder: *mut FmDecoder,
        sink: FmVideoSinkFn,
        user_data: *mut c_void,
    ) -> FmStatus;

    pub fn fm_decoder_read_audio(
        decoder: *mut FmDecoder,
        sink: FmAudioSinkFn,
        user_data: *mut c_void,
    ) -> FmStatus;

    pub fn fm_decoder_seek(decoder: *mut FmDecoder, secs: f64) -> FmStatus;

    pub fn fm_audio_output_open(
        sample_rate: u32,
        channels: u16,
        out: *mut *mut FmAudioOutput,
    ) -> FmStatus;

    pub fn fm_audio_output_destroy(out: *mut FmAudioOutput);

    pub fn fm_audio_output_start(out: *mut FmAudioOutput) -> FmStatus;

    pub fn fm_audio_output_stop(out: *mut FmAudioOutput) -> FmStatus;

    pub fn fm_audio_output_reset(out: *mut FmAudioOutput) -> FmStatus;

    pub fn fm_audio_output_set_volume(
        out: *mut FmAudioOutput,
        volume: f32,
        muted: u8,
    ) -> FmStatus;

    pub fn fm_audio_output_buffer_size(
        out: *const FmAudioOutput,
        out_frames: *mut u32,
    ) -> FmStatus;

    pub fn fm_audio_output_buffered_frames(
        out: *const FmAudioOutput,
        out_frames: *mut u32,
    ) -> FmStatus;

    pub fn fm_audio_output_available_frames(
        out: *const FmAudioOutput,
        out_frames: *mut u32,
    ) -> FmStatus;

    pub fn fm_audio_output_write_frames(
        out: *mut FmAudioOutput,
        interleaved_samples: *const f32,
        frame_count: usize,
        out_frames_written: *mut usize,
    ) -> FmStatus;
}
