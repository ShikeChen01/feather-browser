//! Live Windows Media Foundation verification and hostile-input tests for
//! `feather-media`. All media fixtures (WAV and uncompressed RGB AVI) are
//! synthesized programmatically in memory.

use std::f64::consts::TAU;
use std::path::PathBuf;
use std::thread;

use feather_media::{
    CanPlay, ErrorKind, MAX_INPUT_BYTES, MediaController, MediaDecoder, MediaEvent, NetworkState,
    OpenOptions, ReadyState, can_play_type,
};

// ---------------------------------------------------------------------------
// Synthetic in-memory media builders (zero checked-in binary blobs)
// ---------------------------------------------------------------------------

/// Builds a valid uncompressed 16-bit signed little-endian PCM WAV file
/// containing a sine wave at `freq_hz` with peak `amplitude` in `[0.0, 1.0]`.
fn build_pcm16_wav(
    sample_rate: u32,
    channels: u16,
    duration_secs: f64,
    freq_hz: f64,
    amplitude: f64,
) -> Vec<u8> {
    let frame_count = (sample_rate as f64 * duration_secs).round() as usize;
    let bytes_per_sample = 2usize;
    let block_align = channels as usize * bytes_per_sample;
    let data_bytes = frame_count * block_align;
    let byte_rate = sample_rate * block_align as u32;
    let riff_size = 36u32 + data_bytes as u32;

    let mut out = Vec::with_capacity(44 + data_bytes);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");

    // fmt chunk (16 bytes for PCM)
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // WAVE_FORMAT_PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&(block_align as u16).to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());

    // data chunk
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_bytes as u32).to_le_bytes());

    for frame in 0..frame_count {
        let t = frame as f64 / sample_rate as f64;
        let sample_f = (TAU * freq_hz * t).sin() * amplitude;
        let sample_i16 = (sample_f * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
        for _ in 0..channels {
            out.extend_from_slice(&sample_i16.to_le_bytes());
        }
    }
    out
}

fn push_chunk(dst: &mut Vec<u8>, fourcc: &[u8; 4], payload: &[u8]) {
    dst.extend_from_slice(fourcc);
    dst.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    dst.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        dst.push(0);
    }
}

fn push_list(dst: &mut Vec<u8>, list_type: &[u8; 4], body: &[u8]) {
    dst.extend_from_slice(b"LIST");
    dst.extend_from_slice(&((4 + body.len()) as u32).to_le_bytes());
    dst.extend_from_slice(list_type);
    dst.extend_from_slice(body);
    if body.len() % 2 == 1 {
        dst.push(0);
    }
}

/// Builds a valid uncompressed 24-bit or 32-bit RGB AVI 1.0 file with an `idx1`
/// keyframe index. Each frame is provided as top-down RGB pixels via
/// `pixel_fn(frame_idx, x, y) -> [r, g, b]`.
///
/// When `bottom_up` is `true`, rows are written bottom-to-top with positive
/// `biHeight` (standard Windows DIB convention); when `false`, rows are written
/// top-to-bottom with negative `biHeight`.
fn build_uncompressed_rgb_avi<F>(
    width: u32,
    height: u32,
    fps: u32,
    frame_count: u32,
    bpp: u16,
    bottom_up: bool,
    mut pixel_fn: F,
) -> Vec<u8>
where
    F: FnMut(u32, u32, u32) -> [u8; 3],
{
    assert!(bpp == 24 || bpp == 32);
    let bytes_per_pixel = (bpp / 8) as usize;
    let raw_row_bytes = width as usize * bytes_per_pixel;
    let row_stride = (raw_row_bytes + 3) & !3;
    let frame_bytes = row_stride * height as usize;

    // 1. avih (56 bytes)
    let mut avih = Vec::with_capacity(56);
    let usec_per_frame = 1_000_000u32 / fps.max(1);
    avih.extend_from_slice(&usec_per_frame.to_le_bytes()); // dwMicroSecPerFrame
    avih.extend_from_slice(&(frame_bytes as u32 * fps).to_le_bytes()); // dwMaxBytesPerSec
    avih.extend_from_slice(&0u32.to_le_bytes()); // dwPaddingGranularity
    avih.extend_from_slice(&0x0000_0110u32.to_le_bytes()); // AVIF_HASINDEX | AVIF_ISINTERLEAVED
    avih.extend_from_slice(&frame_count.to_le_bytes()); // dwTotalFrames
    avih.extend_from_slice(&0u32.to_le_bytes()); // dwInitialFrames
    avih.extend_from_slice(&1u32.to_le_bytes()); // dwStreams
    avih.extend_from_slice(&(frame_bytes as u32).to_le_bytes()); // dwSuggestedBufferSize
    avih.extend_from_slice(&width.to_le_bytes()); // dwWidth
    avih.extend_from_slice(&height.to_le_bytes()); // dwHeight
    avih.extend_from_slice(&[0u8; 16]); // dwReserved[4]
    assert_eq!(avih.len(), 56);

    // 2. strh (56 bytes)
    let mut strh = Vec::with_capacity(56);
    strh.extend_from_slice(b"vids"); // fccType
    strh.extend_from_slice(b"DIB "); // fccHandler
    strh.extend_from_slice(&0u32.to_le_bytes()); // dwFlags
    strh.extend_from_slice(&0u16.to_le_bytes()); // wPriority
    strh.extend_from_slice(&0u16.to_le_bytes()); // wLanguage
    strh.extend_from_slice(&0u32.to_le_bytes()); // dwInitialFrames
    strh.extend_from_slice(&1u32.to_le_bytes()); // dwScale
    strh.extend_from_slice(&fps.to_le_bytes()); // dwRate
    strh.extend_from_slice(&0u32.to_le_bytes()); // dwStart
    strh.extend_from_slice(&frame_count.to_le_bytes()); // dwLength
    strh.extend_from_slice(&(frame_bytes as u32).to_le_bytes()); // dwSuggestedBufferSize
    strh.extend_from_slice(&0u32.to_le_bytes()); // dwQuality
    strh.extend_from_slice(&0u32.to_le_bytes()); // dwSampleSize
    strh.extend_from_slice(&0i16.to_le_bytes()); // rcFrame.left
    strh.extend_from_slice(&0i16.to_le_bytes()); // rcFrame.top
    strh.extend_from_slice(&(width as i16).to_le_bytes()); // rcFrame.right
    strh.extend_from_slice(&(height as i16).to_le_bytes()); // rcFrame.bottom
    assert_eq!(strh.len(), 56);

    // 3. strf (BITMAPINFOHEADER, 40 bytes)
    let bi_height: i32 = if bottom_up {
        height as i32
    } else {
        -(height as i32)
    };
    let mut strf = Vec::with_capacity(40);
    strf.extend_from_slice(&40u32.to_le_bytes()); // biSize
    strf.extend_from_slice(&(width as i32).to_le_bytes()); // biWidth
    strf.extend_from_slice(&bi_height.to_le_bytes()); // biHeight
    strf.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    strf.extend_from_slice(&bpp.to_le_bytes()); // biBitCount
    strf.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    strf.extend_from_slice(&(frame_bytes as u32).to_le_bytes()); // biSizeImage
    strf.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    strf.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    strf.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    strf.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant
    assert_eq!(strf.len(), 40);

    let mut strl = Vec::new();
    push_chunk(&mut strl, b"strh", &strh);
    push_chunk(&mut strl, b"strf", &strf);

    let mut hdrl = Vec::new();
    push_chunk(&mut hdrl, b"avih", &avih);
    push_list(&mut hdrl, b"strl", &strl);

    // 4. movi + idx1
    let mut movi = Vec::with_capacity(frame_count as usize * (8 + frame_bytes));
    let mut idx1 = Vec::with_capacity(frame_count as usize * 16);
    let mut frame_buf = vec![0u8; frame_bytes];

    for frame_idx in 0..frame_count {
        frame_buf.fill(0);
        for visual_y in 0..height {
            let mem_y = if bottom_up {
                height - 1 - visual_y
            } else {
                visual_y
            };
            let row_offset = mem_y as usize * row_stride;
            for x in 0..width {
                let [r, g, b] = pixel_fn(frame_idx, x, visual_y);
                let px = row_offset + x as usize * bytes_per_pixel;
                frame_buf[px] = b;
                frame_buf[px + 1] = g;
                frame_buf[px + 2] = r;
                if bytes_per_pixel == 4 {
                    // Intentionally zero the padding byte so tests verify alpha is forced to 0xFF.
                    frame_buf[px + 3] = 0x00;
                }
            }
        }

        // Offset from the start of the "movi" FourCC.
        let chunk_offset = 4u32 + movi.len() as u32;
        push_chunk(&mut movi, b"00db", &frame_buf);

        idx1.extend_from_slice(b"00db");
        idx1.extend_from_slice(&0x0000_0010u32.to_le_bytes()); // AVIIF_KEYFRAME
        idx1.extend_from_slice(&chunk_offset.to_le_bytes());
        idx1.extend_from_slice(&(frame_bytes as u32).to_le_bytes());
    }

    let mut riff_body = Vec::new();
    push_list(&mut riff_body, b"hdrl", &hdrl);
    push_list(&mut riff_body, b"movi", &movi);
    push_chunk(&mut riff_body, b"idx1", &idx1);

    let mut avi = Vec::with_capacity(12 + riff_body.len());
    avi.extend_from_slice(b"RIFF");
    avi.extend_from_slice(&((4 + riff_body.len()) as u32).to_le_bytes());
    avi.extend_from_slice(b"AVI ");
    avi.extend_from_slice(&riff_body);
    avi
}

/// Builds a tiny hostile AVI header declaring arbitrary `width x height`
/// without allocating gigabytes of pixel payload.
fn build_hostile_dimension_avi(width: u32, height: u32) -> Vec<u8> {
    let fake_frame = [0u8; 64];

    let mut avih = Vec::with_capacity(56);
    avih.extend_from_slice(&100_000u32.to_le_bytes());
    avih.extend_from_slice(&640u32.to_le_bytes());
    avih.extend_from_slice(&0u32.to_le_bytes());
    avih.extend_from_slice(&0x10u32.to_le_bytes());
    avih.extend_from_slice(&1u32.to_le_bytes());
    avih.extend_from_slice(&0u32.to_le_bytes());
    avih.extend_from_slice(&1u32.to_le_bytes());
    avih.extend_from_slice(&64u32.to_le_bytes());
    avih.extend_from_slice(&width.to_le_bytes());
    avih.extend_from_slice(&height.to_le_bytes());
    avih.extend_from_slice(&[0u8; 16]);

    let mut strh = Vec::with_capacity(56);
    strh.extend_from_slice(b"vids");
    strh.extend_from_slice(b"DIB ");
    strh.extend_from_slice(&0u32.to_le_bytes());
    strh.extend_from_slice(&0u16.to_le_bytes());
    strh.extend_from_slice(&0u16.to_le_bytes());
    strh.extend_from_slice(&0u32.to_le_bytes());
    strh.extend_from_slice(&1u32.to_le_bytes());
    strh.extend_from_slice(&10u32.to_le_bytes());
    strh.extend_from_slice(&0u32.to_le_bytes());
    strh.extend_from_slice(&1u32.to_le_bytes());
    strh.extend_from_slice(&64u32.to_le_bytes());
    strh.extend_from_slice(&0u32.to_le_bytes());
    strh.extend_from_slice(&0u32.to_le_bytes());
    strh.extend_from_slice(&0i16.to_le_bytes());
    strh.extend_from_slice(&0i16.to_le_bytes());
    strh.extend_from_slice(&(width.min(i16::MAX as u32) as i16).to_le_bytes());
    strh.extend_from_slice(&(height.min(i16::MAX as u32) as i16).to_le_bytes());

    let mut strf = Vec::with_capacity(40);
    strf.extend_from_slice(&40u32.to_le_bytes());
    strf.extend_from_slice(&(width as i32).to_le_bytes());
    strf.extend_from_slice(&(height as i32).to_le_bytes());
    strf.extend_from_slice(&1u16.to_le_bytes());
    strf.extend_from_slice(&24u16.to_le_bytes());
    strf.extend_from_slice(&0u32.to_le_bytes());
    strf.extend_from_slice(&64u32.to_le_bytes());
    strf.extend_from_slice(&0i32.to_le_bytes());
    strf.extend_from_slice(&0i32.to_le_bytes());
    strf.extend_from_slice(&0u32.to_le_bytes());
    strf.extend_from_slice(&0u32.to_le_bytes());

    let mut strl = Vec::new();
    push_chunk(&mut strl, b"strh", &strh);
    push_chunk(&mut strl, b"strf", &strf);

    let mut hdrl = Vec::new();
    push_chunk(&mut hdrl, b"avih", &avih);
    push_list(&mut hdrl, b"strl", &strl);

    let mut movi = Vec::new();
    push_chunk(&mut movi, b"00db", &fake_frame);

    let mut riff_body = Vec::new();
    push_list(&mut riff_body, b"hdrl", &hdrl);
    push_list(&mut riff_body, b"movi", &movi);

    let mut avi = Vec::with_capacity(12 + riff_body.len());
    avi.extend_from_slice(b"RIFF");
    avi.extend_from_slice(&((4 + riff_body.len()) as u32).to_le_bytes());
    avi.extend_from_slice(b"AVI ");
    avi.extend_from_slice(&riff_body);
    avi
}

fn rms(samples: &[f32]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
    (sum_sq / samples.len() as f64).sqrt()
}

// ---------------------------------------------------------------------------
// 1. Real WMF Audio Tests (WAV mono + stereo + seek + open_file)
// ---------------------------------------------------------------------------

#[test]
fn wmf_decodes_stereo_pcm16_wav_and_seeks() {
    let wav = build_pcm16_wav(44_100, 2, 0.5, 440.0, 0.85);
    let mut decoder = MediaDecoder::open_bytes(&wav, Some("audio/wav"))
        .expect("WMF should open in-memory stereo WAV");

    let probe = decoder.probe();
    assert!(probe.has_audio);
    assert!(!probe.has_video);
    assert_eq!(probe.audio_channels, 2);
    assert_eq!(probe.audio_sample_rate, 44_100);
    assert_eq!(probe.audio_bits_per_sample, 16);
    assert!(
        (probe.duration_secs - 0.5).abs() < 0.01,
        "unexpected WAV duration: {}",
        probe.duration_secs
    );
    assert!(probe.seekable, "WAV byte stream should be seekable");
    assert_eq!(probe.video_width, 0);
    assert_eq!(probe.video_height, 0);

    // Reading video on an audio-only stream yields Ok(None).
    assert_eq!(decoder.next_video_frame().expect("video eof"), None);

    // Decode all audio chunks.
    let mut all_samples = Vec::new();
    let mut last_pts = -1.0f64;
    while let Some(chunk) = decoder.next_audio_chunk().expect("audio chunk") {
        assert_eq!(chunk.sample_rate, 44_100);
        assert_eq!(chunk.channels, 2);
        assert!(chunk.pts_secs >= last_pts - 1e-6);
        last_pts = chunk.pts_secs;
        all_samples.extend_from_slice(&chunk.samples);
    }

    let expected_total = 22_050 * 2;
    assert_eq!(
        all_samples.len(),
        expected_total,
        "decoded WAV sample count mismatch"
    );
    assert!(all_samples.iter().all(|s| s.is_finite() && s.abs() <= 1.01));

    let full_rms = rms(&all_samples);
    // Theoretical RMS for 0.85 * sin(wt) is 0.85 / sqrt(2) ~= 0.6010.
    assert!(
        (0.55..=0.65).contains(&full_rms),
        "unexpected decoded WAV RMS amplitude: {full_rms}"
    );

    // Seek to 0.25 s and re-decode the second half.
    decoder.seek(0.25).expect("WAV seek to 0.25s");
    let mut half_samples = Vec::new();
    let mut first_seek_pts = None;
    while let Some(chunk) = decoder.next_audio_chunk().expect("post-seek audio chunk") {
        if first_seek_pts.is_none() {
            first_seek_pts = Some(chunk.pts_secs);
        }
        half_samples.extend_from_slice(&chunk.samples);
    }
    let half_expected = expected_total / 2;
    let diff = half_samples.len().abs_diff(half_expected);
    assert!(
        diff <= 4096,
        "post-seek sample count {} differed from expected {} by {}",
        half_samples.len(),
        half_expected,
        diff
    );
    let seek_rms = rms(&half_samples);
    assert!(
        (0.55..=0.65).contains(&seek_rms),
        "unexpected post-seek WAV RMS: {seek_rms}"
    );
    if let Some(pts) = first_seek_pts {
        assert!(
            (pts - 0.25).abs() < 0.05,
            "post-seek first chunk pts {pts} not near 0.25s"
        );
    }
}

#[test]
fn wmf_decodes_mono_wav_with_magic_sniffing_and_open_file() {
    let wav = build_pcm16_wav(44_100, 1, 0.5, 440.0, 0.8);

    // Open with mime_hint = None to exercise magic-byte sniffing.
    let mut mem_dec = MediaDecoder::open_bytes(&wav, None).expect("sniffed mono WAV");
    let probe = mem_dec.probe();
    assert!(probe.has_audio && !probe.has_video);
    assert_eq!(probe.audio_channels, 1);
    assert_eq!(probe.audio_sample_rate, 44_100);
    let mut count = 0usize;
    while let Some(chunk) = mem_dec.next_audio_chunk().expect("mono chunk") {
        count += chunk.samples.len();
    }
    assert_eq!(count, 22_050);

    // Also test `open_file` against a temporary WAV file on disk.
    let mut tmp_path: PathBuf = std::env::temp_dir();
    tmp_path.push(format!(
        "feather_media_test_{}_{}.wav",
        std::process::id(),
        440
    ));
    std::fs::write(&tmp_path, &wav).expect("write temp wav");
    let file_result = (|| {
        let mut file_dec = MediaDecoder::open_file(&tmp_path)?;
        let p = file_dec.probe();
        assert!(p.has_audio);
        assert_eq!(p.audio_channels, 1);
        assert_eq!(p.audio_sample_rate, 44_100);
        let first = file_dec.next_audio_chunk()?;
        assert!(first.is_some());
        Ok::<(), feather_media::Error>(())
    })();
    let _ = std::fs::remove_file(&tmp_path);
    file_result.expect("open_file WAV");
}

// ---------------------------------------------------------------------------
// 2. Real WMF Video Tests (24-bit & 32-bit RGB AVI, solid colors + quadrants)
// ---------------------------------------------------------------------------

#[test]
fn wmf_decodes_24bit_rgb_avi_frames_and_seeks_back_to_start() {
    let avi = build_uncompressed_rgb_avi(64, 48, 10, 3, 24, true, |frame, _x, _y| match frame {
        0 => [255, 0, 0],
        1 => [0, 255, 0],
        _ => [0, 0, 255],
    });

    let mut decoder = MediaDecoder::open_bytes(&avi, Some("video/x-msvideo"))
        .expect("WMF should open in-memory 24-bit AVI");

    let probe = decoder.probe();
    assert!(probe.has_video);
    assert!(!probe.has_audio);
    assert_eq!(probe.video_width, 64);
    assert_eq!(probe.video_height, 48);
    assert!(
        (probe.fps - 10.0).abs() < 0.05,
        "unexpected AVI fps: {}",
        probe.fps
    );
    assert!(
        (probe.duration_secs - 0.3).abs() < 0.02,
        "unexpected AVI duration: {}",
        probe.duration_secs
    );
    assert!(probe.seekable, "indexed AVI should be seekable");

    let expected_colors = [[255u8, 0, 0, 255], [0u8, 255, 0, 255], [0u8, 0, 255, 255]];
    for (idx, expected) in expected_colors.iter().enumerate() {
        let frame = decoder
            .next_video_frame()
            .expect("decode video frame")
            .expect("expected 3 frames");
        assert_eq!(frame.width, 64);
        assert_eq!(frame.height, 48);
        assert_eq!(frame.rgba.len(), 64 * 48 * 4);
        assert_eq!(frame.pixel(0, 0), Some(*expected), "frame {idx} top-left");
        assert_eq!(frame.pixel(32, 24), Some(*expected), "frame {idx} center");
        assert_eq!(
            frame.pixel(63, 47),
            Some(*expected),
            "frame {idx} bottom-right"
        );
        let expected_pts = idx as f64 * 0.1;
        assert!(
            (frame.pts_secs - expected_pts).abs() < 0.02,
            "frame {idx} pts {} != {expected_pts}",
            frame.pts_secs
        );
    }
    assert_eq!(decoder.next_video_frame().expect("video EOF"), None);

    // Seek back to frame 0 and confirm solid red again.
    decoder.seek(0.0).expect("seek AVI back to 0.0");
    let frame0 = decoder
        .next_video_frame()
        .expect("re-decode frame 0")
        .expect("frame 0 after seek");
    assert_eq!(frame0.pixel(0, 0), Some([255, 0, 0, 255]));
    assert_eq!(frame0.pixel(63, 47), Some([255, 0, 0, 255]));
}

#[test]
fn wmf_preserves_top_down_orientation_and_opaque_alpha_for_24bit_and_32bit_avi() {
    let quadrant_color = |_frame: u32, x: u32, y: u32| -> [u8; 3] {
        match (x < 32, y < 24) {
            (true, true) => [255, 0, 0],     // Top-Left: Red
            (false, true) => [0, 255, 0],    // Top-Right: Green
            (true, false) => [0, 0, 255],    // Bottom-Left: Blue
            (false, false) => [255, 255, 0], // Bottom-Right: Yellow
        }
    };

    for (bpp, bottom_up) in [(24u16, true), (32u16, true), (24u16, false), (32u16, false)] {
        let avi = build_uncompressed_rgb_avi(64, 48, 10, 2, bpp, bottom_up, quadrant_color);
        // Also exercise mime_hint = None magic-byte sniffing on AVI.
        let mut decoder =
            MediaDecoder::open_bytes(&avi, None).expect("WMF should open sniffed quadrant AVI");
        let frame = decoder
            .next_video_frame()
            .expect("decode quadrant frame")
            .expect("expected quadrant frame");
        assert_eq!(frame.width, 64);
        assert_eq!(frame.height, 48);

        assert_eq!(
            frame.pixel(4, 4),
            Some([255, 0, 0, 255]),
            "bpp={bpp} bottom_up={bottom_up} top-left must be red"
        );
        assert_eq!(
            frame.pixel(60, 4),
            Some([0, 255, 0, 255]),
            "bpp={bpp} bottom_up={bottom_up} top-right must be green"
        );
        assert_eq!(
            frame.pixel(4, 44),
            Some([0, 0, 255, 255]),
            "bpp={bpp} bottom_up={bottom_up} bottom-left must be blue"
        );
        assert_eq!(
            frame.pixel(60, 44),
            Some([255, 255, 0, 255]),
            "bpp={bpp} bottom_up={bottom_up} bottom-right must be yellow"
        );
    }

    // Also verify non-multiple-of-4 width (65x47, 24-bit DIB row padding = 196 bytes).
    let odd_avi = build_uncompressed_rgb_avi(65, 47, 10, 1, 24, true, |_, x, y| {
        if x < 33 && y < 23 {
            [250, 20, 30]
        } else {
            [30, 40, 240]
        }
    });
    let mut odd_dec = MediaDecoder::open_bytes(&odd_avi, Some("video/x-msvideo"))
        .expect("WMF should open odd-width 24-bit AVI");
    let odd_frame = odd_dec
        .next_video_frame()
        .expect("decode odd-width frame")
        .expect("expected odd-width frame");
    assert_eq!(odd_frame.width, 65);
    assert_eq!(odd_frame.height, 47);
    assert_eq!(odd_frame.pixel(0, 0), Some([250, 20, 30, 255]));
    assert_eq!(odd_frame.pixel(64, 46), Some([30, 40, 240, 255]));
}

// ---------------------------------------------------------------------------
// 3. End-to-End MediaController Playback, Looping & Frame Compaction Tests
// ---------------------------------------------------------------------------

#[test]
fn media_controller_playback_events_looping_and_release_frame() {
    let avi = build_uncompressed_rgb_avi(64, 48, 10, 3, 24, true, |frame, _x, _y| match frame {
        0 => [255, 0, 0],
        1 => [0, 255, 0],
        _ => [0, 0, 255],
    });

    let mut ctrl = MediaController::new();
    assert_eq!(ctrl.ready_state(), ReadyState::HaveNothing);
    assert_eq!(ctrl.network_state(), NetworkState::Empty);

    let decoder = MediaDecoder::open_bytes(&avi, Some("video/x-msvideo")).expect("open AVI");
    ctrl.attach(decoder).expect("attach decoder");

    assert_eq!(ctrl.ready_state(), ReadyState::HaveEnoughData);
    assert_eq!(ctrl.network_state(), NetworkState::Idle);
    assert_eq!(ctrl.video_width(), 64);
    assert_eq!(ctrl.video_height(), 48);
    assert!((ctrl.duration() - 0.3).abs() < 0.02);
    assert!(ctrl.paused());
    assert!(!ctrl.ended());
    assert_eq!(
        ctrl.current_frame().and_then(|f| f.pixel(10, 10)),
        Some([255, 0, 0, 255])
    );

    let load_events = ctrl.drain_events();
    assert!(load_events.contains(&MediaEvent::LoadStart));
    assert!(load_events.contains(&MediaEvent::LoadedMetadata));
    assert!(load_events.contains(&MediaEvent::LoadedData));
    assert!(load_events.contains(&MediaEvent::CanPlay));
    assert!(load_events.contains(&MediaEvent::CanPlayThrough));

    // Start playback and advance to 0.15s (frame 1 = green).
    ctrl.play().expect("play");
    assert!(ctrl.is_playing());
    ctrl.advance(0.15).expect("advance to 0.15s");
    assert!((ctrl.current_time() - 0.15).abs() < 1e-6);
    assert_eq!(
        ctrl.current_frame().and_then(|f| f.pixel(10, 10)),
        Some([0, 255, 0, 255]),
        "at t=0.15s current frame should be frame 1 (green)"
    );

    let play_events = ctrl.drain_events();
    assert!(play_events.contains(&MediaEvent::Play));
    assert!(play_events.contains(&MediaEvent::Playing));
    assert!(play_events.contains(&MediaEvent::TimeUpdate));

    // Advance to 0.25s (frame 2 = blue).
    ctrl.advance(0.10).expect("advance to 0.25s");
    assert_eq!(
        ctrl.current_frame().and_then(|f| f.pixel(10, 10)),
        Some([0, 0, 255, 255]),
        "at t=0.25s current frame should be frame 2 (blue)"
    );
    ctrl.drain_events();

    // Advance past end (0.30s) -> Ended.
    ctrl.advance(0.10).expect("advance past end");
    assert!(ctrl.ended());
    assert!(!ctrl.is_playing());
    let end_events = ctrl.drain_events();
    assert!(end_events.contains(&MediaEvent::TimeUpdate));
    assert!(end_events.contains(&MediaEvent::Ended));

    // Calling play() after Ended rewinds cleanly to 0.0 and emits Play + Playing.
    ctrl.play().expect("replay after ended");
    assert!(!ctrl.ended());
    assert!(ctrl.is_playing());
    assert_eq!(ctrl.current_time(), 0.0);
    assert_eq!(
        ctrl.current_frame().and_then(|f| f.pixel(10, 10)),
        Some([255, 0, 0, 255])
    );
    let replay_events = ctrl.drain_events();
    assert!(replay_events.contains(&MediaEvent::Play));
    assert!(replay_events.contains(&MediaEvent::Playing));

    // Enable looping, seek back to 0, resume, and advance past end -> wraps cleanly.
    ctrl.set_loop(true);
    assert!(ctrl.loop_enabled());
    ctrl.seek(0.0).expect("seek to 0");
    assert!(!ctrl.ended());
    let seek_events = ctrl.drain_events();
    assert!(seek_events.contains(&MediaEvent::Seeking));
    assert!(seek_events.contains(&MediaEvent::Seeked));

    ctrl.advance(0.35).expect("loop wrap around");
    assert!(!ctrl.ended(), "looping playback must not enter ended state");
    assert!(
        (ctrl.current_time() - 0.05).abs() < 0.02,
        "wrapped time {} should be near 0.05s",
        ctrl.current_time()
    );
    assert_eq!(
        ctrl.current_frame().and_then(|f| f.pixel(10, 10)),
        Some([255, 0, 0, 255]),
        "wrapped frame at 0.05s should be frame 0 (red)"
    );
    let loop_events = ctrl.drain_events();
    assert!(!loop_events.contains(&MediaEvent::Ended));

    // Volume, mute, playback rate, and pause events.
    ctrl.set_volume(0.5);
    assert!((ctrl.volume() - 0.5).abs() < 1e-6);
    assert!((ctrl.effective_volume() - 0.5).abs() < 1e-6);
    ctrl.set_muted(true);
    assert_eq!(ctrl.effective_volume(), 0.0);
    ctrl.set_playback_rate(2.0);
    assert!((ctrl.playback_rate() - 2.0).abs() < 1e-6);
    ctrl.pause();
    assert!(ctrl.paused());
    let prop_events = ctrl.drain_events();
    assert!(prop_events.contains(&MediaEvent::VolumeChange));
    assert!(prop_events.contains(&MediaEvent::RateChange));
    assert!(prop_events.contains(&MediaEvent::Pause));

    // Background-tab memory compaction: release_frame() drops the RGBA buffer.
    assert!(ctrl.frame_bytes_allocated() >= 64 * 48 * 4);
    ctrl.release_frame();
    assert!(ctrl.current_frame().is_none());
    assert_eq!(ctrl.frame_bytes_allocated(), 0);

    // Foreground recovery: ensure_frame() re-decodes the current frame on demand.
    let recovered = ctrl
        .ensure_frame()
        .expect("re-decode released frame")
        .expect("frame recovered");
    assert_eq!(recovered.pixel(10, 10), Some([255, 0, 0, 255]));
    assert!(ctrl.frame_bytes_allocated() >= 64 * 48 * 4);
}

#[test]
fn media_controller_audio_only_playback_and_pull() {
    let wav = build_pcm16_wav(44_100, 2, 0.25, 440.0, 0.75);
    let mut ctrl = MediaController::new();
    ctrl.load_bytes(&wav, Some("audio/wav"))
        .expect("controller load WAV");

    assert_eq!(ctrl.ready_state(), ReadyState::HaveEnoughData);
    assert_eq!(ctrl.network_state(), NetworkState::Idle);
    assert_eq!(ctrl.video_width(), 0);
    assert_eq!(ctrl.video_height(), 0);
    assert!(ctrl.current_frame().is_none());
    assert!((ctrl.duration() - 0.25).abs() < 0.02);

    ctrl.play().expect("play audio");
    let chunk = ctrl
        .pull_audio_chunk()
        .expect("pull audio")
        .expect("expected audio chunk");
    assert_eq!(chunk.sample_rate, 44_100);
    assert_eq!(chunk.channels, 2);
    assert!(!chunk.samples.is_empty());

    ctrl.advance(0.30).expect("advance audio past end");
    assert!(ctrl.ended());
    assert!(ctrl.drain_events().contains(&MediaEvent::Ended));
}

#[test]
fn media_controller_load_error_emits_error_and_sets_no_source() {
    let mut ctrl = MediaController::new();
    let err = ctrl
        .load_bytes(b"not a valid media file at all", Some("video/mp4"))
        .expect_err("garbage must fail to load");
    assert_ne!(err.kind(), ErrorKind::Internal);
    assert_eq!(ctrl.network_state(), NetworkState::NoSource);
    assert_eq!(ctrl.ready_state(), ReadyState::HaveNothing);
    assert!(ctrl.current_frame().is_none());
    let events = ctrl.drain_events();
    assert_eq!(events, vec![MediaEvent::LoadStart, MediaEvent::Error]);
}

// ---------------------------------------------------------------------------
// 4. HTML5 can_play_type Matrix
// ---------------------------------------------------------------------------

#[test]
fn can_play_type_html5_matrix() {
    // WAV
    assert_eq!(can_play_type("audio/wav"), CanPlay::Maybe);
    assert_eq!(can_play_type("audio/wav").as_str(), "maybe");
    assert_eq!(can_play_type(r#"audio/wav; codecs="1""#), CanPlay::Probably);
    assert_eq!(can_play_type(r#"audio/wav; codecs="3""#), CanPlay::Probably);
    assert_eq!(can_play_type("audio/x-wav; codecs=1"), CanPlay::Probably);
    assert_eq!(can_play_type(r#"audio/wav; codecs="opus""#), CanPlay::No);

    // MP4 video & audio
    assert_eq!(can_play_type("video/mp4"), CanPlay::Maybe);
    assert_eq!(
        can_play_type(r#"video/mp4; codecs="avc1.42E01E, mp4a.40.2""#),
        CanPlay::Probably
    );
    assert_eq!(
        can_play_type(r#"video/mp4; codecs="avc1.42E01E, mp4a.40.2""#).as_str(),
        "probably"
    );
    assert_eq!(
        can_play_type(r#"  VIDEO/MP4 ; CODECS="AVC1.640028 , mp4a.40.5"  "#),
        CanPlay::Probably
    );
    assert_eq!(
        can_play_type(r#"video/mp4; codecs="hvc1.1.6.L93.B0""#),
        CanPlay::Maybe
    );
    assert_eq!(can_play_type("audio/mp4"), CanPlay::Maybe);
    assert_eq!(
        can_play_type(r#"audio/mp4; codecs="mp4a.40.2""#),
        CanPlay::Probably
    );
    // Video codec inside audio/mp4 must be rejected.
    assert_eq!(
        can_play_type(r#"audio/mp4; codecs="avc1.42E01E""#),
        CanPlay::No
    );

    // MP3, FLAC, AVI, WMV/WMA
    assert_eq!(can_play_type("audio/mpeg"), CanPlay::Probably);
    assert_eq!(
        can_play_type(r#"audio/mpeg; codecs="mp3""#),
        CanPlay::Probably
    );
    assert_eq!(can_play_type("audio/flac"), CanPlay::Probably);
    assert_eq!(can_play_type("video/x-msvideo"), CanPlay::Maybe);
    assert_eq!(
        can_play_type(r#"video/x-msvideo; codecs="mjpg""#),
        CanPlay::Probably
    );
    assert_eq!(can_play_type("video/x-ms-wmv"), CanPlay::Maybe);
    assert_eq!(can_play_type("audio/x-ms-wma"), CanPlay::Maybe);

    // Unsupported containers & codecs
    assert_eq!(can_play_type(r#"video/ogg; codecs="theora""#), CanPlay::No);
    assert_eq!(can_play_type(r#"video/ogg; codecs="theora""#).as_str(), "");
    assert_eq!(can_play_type(r#"audio/ogg; codecs="vorbis""#), CanPlay::No);
    assert_eq!(
        can_play_type(r#"video/mp4; codecs="vp09.00.10.08""#),
        CanPlay::No
    );
    assert_eq!(can_play_type("text/html"), CanPlay::No);
    assert_eq!(can_play_type("application/octet-stream"), CanPlay::No);

    // Malformed / hostile MIME strings
    assert_eq!(can_play_type(""), CanPlay::No);
    assert_eq!(can_play_type("   \t\r\n "), CanPlay::No);
    assert_eq!(can_play_type("not-a-mime"), CanPlay::No);
    assert_eq!(can_play_type("video/"), CanPlay::No);
    assert_eq!(can_play_type("/mp4"), CanPlay::No);
    assert_eq!(can_play_type("video/mp4/extra"), CanPlay::No);
    assert_eq!(can_play_type(r#"video/mp4; codecs="unclosed"#), CanPlay::No);
    assert_eq!(
        can_play_type(r#"video/mp4; codecs="avc1.ZZZZZZ""#),
        CanPlay::No
    );
    assert_eq!(
        can_play_type(r#"video/mp4; codecs="avc1.42E01E,""#),
        CanPlay::No
    );
    assert_eq!(can_play_type("video/mp4; =bad"), CanPlay::No);
    assert_eq!(
        can_play_type(r#"video/mp4; codecs="avc1.42E01E"; codecs="mp4a.40.2""#),
        CanPlay::No
    );
    let huge = "a".repeat(4096);
    assert_eq!(can_play_type(&huge), CanPlay::No);
}

// ---------------------------------------------------------------------------
// 5. Hostile Inputs, Bounds Caps & Multi-Thread Concurrency Tests
// ---------------------------------------------------------------------------

#[test]
fn hostile_inputs_return_clean_errors_without_panics_or_leaks() {
    // 1. Empty slice
    let err = MediaDecoder::open_bytes(b"", Some("audio/wav")).expect_err("empty");
    assert_eq!(err.kind(), ErrorKind::InvalidArgument);

    // 2. Deterministic pseudo-random garbage with various hints
    let mut rng = 0x1234_5678_9ABC_DEF0u64;
    let mut garbage = vec![0u8; 4096];
    for byte in &mut garbage {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
        *byte = (rng >> 32) as u8;
    }
    for hint in [
        None,
        Some("audio/wav"),
        Some("video/x-msvideo"),
        Some("video/mp4"),
    ] {
        assert!(
            MediaDecoder::open_bytes(&garbage, hint).is_err(),
            "garbage with hint {hint:?} must fail"
        );
    }

    // 3. Truncated WAV headers
    let valid_wav = build_pcm16_wav(44_100, 1, 0.1, 440.0, 0.5);
    for trunc_len in [1usize, 4, 8, 12, 20, 36, 40] {
        assert!(
            MediaDecoder::open_bytes(&valid_wav[..trunc_len], Some("audio/wav")).is_err(),
            "truncated WAV ({trunc_len} bytes) must fail"
        );
    }

    // 4. Truncated AVI headers
    let valid_avi = build_uncompressed_rgb_avi(32, 32, 10, 1, 24, true, |_, _, _| [10, 20, 30]);
    for trunc_len in [1usize, 4, 12, 32, 64, 120, 160] {
        assert!(
            MediaDecoder::open_bytes(&valid_avi[..trunc_len], Some("video/x-msvideo")).is_err(),
            "truncated AVI ({trunc_len} bytes) must fail"
        );
    }

    // 5. Oversized / malformed AVI dimensions (65535x65535, 5000x64, 0x48)
    for (w, h) in [(65535u32, 65535u32), (5000, 64), (64, 5000), (0, 48)] {
        let hostile_avi = build_hostile_dimension_avi(w, h);
        let err = MediaDecoder::open_bytes(&hostile_avi, Some("video/x-msvideo"))
            .expect_err("hostile dimensions must be rejected");
        assert!(
            matches!(
                err.kind(),
                ErrorKind::TooLarge | ErrorKind::BadMedia | ErrorKind::UnsupportedFormat
            ),
            "unexpected error kind for {w}x{h}: {err:?}"
        );
    }

    // 5b. Hostile WAV fmt headers (0 channels, 200 channels, 0 sample rate)
    for (bad_ch, bad_sr) in [(0u16, 44_100u32), (200u16, 44_100u32), (1u16, 0u32)] {
        let mut bad_wav = build_pcm16_wav(44_100, 1, 0.05, 440.0, 0.5);
        bad_wav[22..24].copy_from_slice(&bad_ch.to_le_bytes());
        bad_wav[24..28].copy_from_slice(&bad_sr.to_le_bytes());
        assert!(
            MediaDecoder::open_bytes(&bad_wav, Some("audio/wav")).is_err(),
            "hostile WAV (ch={bad_ch}, sr={bad_sr}) must fail"
        );
    }

    // 5c. Hostile AVI with valid 64x48 header but severely truncated frame chunk
    let short_payload_avi = build_hostile_dimension_avi(64, 48);
    if let Ok(mut dec) = MediaDecoder::open_bytes(&short_payload_avi, Some("video/x-msvideo")) {
        // Opening may succeed because header is 64x48, but decoding the 64-byte
        // truncated frame must return a clean error or EOF without OOB read.
        let res = dec.next_video_frame();
        assert!(
            res.is_err() || res.ok() == Some(None),
            "truncated frame chunk must not return bogus frame"
        );
    }

    // 6. Over-cap input length (custom cap via OpenOptions + exceeding MAX_INPUT_BYTES)
    let small_opts = OpenOptions {
        mime_hint: Some("audio/wav"),
        origin_name: None,
        max_input_bytes: 1024,
    };
    let err = MediaDecoder::open_bytes_with_options(&valid_wav, &small_opts)
        .expect_err("over custom cap");
    assert_eq!(err.kind(), ErrorKind::TooLarge);

    // Ensure MAX_INPUT_BYTES cap itself rejects slices exceeding 64 MiB.
    let over_cap = vec![0u8; MAX_INPUT_BYTES + 1];
    let err = MediaDecoder::open_bytes(&over_cap, Some("audio/wav")).expect_err("over default cap");
    assert_eq!(err.kind(), ErrorKind::TooLarge);
    drop(over_cap);

    // 7. Non-finite seek arguments
    let mut dec = MediaDecoder::open_bytes(&valid_wav, Some("audio/wav")).expect("open valid wav");
    assert_eq!(
        dec.seek(f64::NAN).unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        dec.seek(f64::INFINITY).unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        dec.seek(f64::NEG_INFINITY).unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );

    // 8. open_file rejects URLs, empty paths, and nonexistent files
    assert_eq!(
        MediaDecoder::open_file("http://127.0.0.1/video.mp4")
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        MediaDecoder::open_file("").unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        MediaDecoder::open_file(r"C:\nonexistent_feather_media_dir\missing_99999.wav")
            .unwrap_err()
            .kind(),
        ErrorKind::Io
    );
}

#[test]
fn concurrent_threads_open_decode_and_teardown_wmf_cleanly() {
    let wav = std::sync::Arc::new(build_pcm16_wav(44_100, 1, 0.1, 440.0, 0.7));
    let avi = std::sync::Arc::new(build_uncompressed_rgb_avi(
        32,
        24,
        10,
        2,
        24,
        true,
        |frame, _, _| {
            if frame == 0 {
                [200, 10, 20]
            } else {
                [20, 200, 10]
            }
        },
    ));

    let mut handles = Vec::new();
    for _ in 0..4 {
        let wav_ref = std::sync::Arc::clone(&wav);
        let avi_ref = std::sync::Arc::clone(&avi);
        handles.push(thread::spawn(move || {
            for _ in 0..3 {
                let mut a = MediaDecoder::open_bytes(&wav_ref, Some("audio/wav"))
                    .expect("concurrent wav open");
                let mut total = 0usize;
                while let Some(c) = a.next_audio_chunk().expect("concurrent audio") {
                    total += c.samples.len();
                }
                assert_eq!(total, 4_410);

                let mut v = MediaDecoder::open_bytes(&avi_ref, Some("video/x-msvideo"))
                    .expect("concurrent avi open");
                let f0 = v.next_video_frame().expect("v0").expect("frame 0");
                let f1 = v.next_video_frame().expect("v1").expect("frame 1");
                assert_eq!(f0.pixel(0, 0), Some([200, 10, 20, 255]));
                assert_eq!(f1.pixel(0, 0), Some([20, 200, 10, 255]));
            }
        }));
    }

    for h in handles {
        h.join().expect("worker thread panicked");
    }
}

#[test]
fn can_play_type_skips_empty_parameters_and_knows_webm() {
    for t in [
        "video/mp4;",
        "video/mp4;codecs",
        "video/mp4;codecs=",
        "audio/wav; foo; codecs=",
    ] {
        assert_eq!(can_play_type(t), CanPlay::Maybe, "{t}");
    }
    assert_eq!(can_play_type("video/webm"), CanPlay::Maybe);
    assert_eq!(
        can_play_type(r#"video/webm; codecs="vp9, opus""#),
        CanPlay::Probably
    );
    assert_eq!(
        can_play_type(r#"audio/webm; codecs="vorbis""#),
        CanPlay::Probably
    );
    assert_eq!(can_play_type(r#"audio/webm; codecs="vp9""#), CanPlay::No);
    assert_eq!(can_play_type(r#"video/webm; codecs="bogus""#), CanPlay::No);
}

#[test]
fn can_play_type_knows_mpeg4_part2() {
    assert_eq!(
        can_play_type(r#"video/3gpp; codecs="mp4v.20.8""#),
        CanPlay::Probably
    );
    assert_eq!(
        can_play_type(r#"video/mp4; codecs="mp4v.20.240""#),
        CanPlay::Probably
    );
    assert_eq!(
        can_play_type(r#"video/mp4; codecs="mp4v.20.""#),
        CanPlay::No
    );
}
