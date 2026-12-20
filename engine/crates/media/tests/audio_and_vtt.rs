//! Integration tests for WASAPI audio output, `AudioSink` pumping through
//! `MediaController`, W3C WebVTT parsing, and HTML5 `<track>` (`TextTrack`)
//! cue activation.

use std::f64::consts::TAU;
#[cfg(windows)]
use std::ffi::c_void;
#[cfg(windows)]
use std::ptr;

use feather_media::{
    AudioOutput, AudioSink, CueAlign, CueLine, ErrorKind, MAX_VTT_BYTES, MAX_VTT_CUES,
    MediaController, MediaDecoder, MemoryAudioSink, NullAudioSink, TextTrack, TextTrackKind,
    TextTrackMode, WritingDirection, parse_timestamp, parse_webvtt, sanitize_sample,
    strip_cue_markup,
};

fn build_pcm16_wav(
    sample_rate: u32,
    channels: u16,
    duration_secs: f64,
    freq_hz: f64,
    amplitude: f64,
) -> Vec<u8> {
    let frame_count = (sample_rate as f64 * duration_secs).round() as usize;
    let block_align = channels as usize * 2;
    let data_bytes = frame_count * block_align;
    let byte_rate = sample_rate * block_align as u32;
    let riff_size = 36u32 + data_bytes as u32;

    let mut out = Vec::with_capacity(44 + data_bytes);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&(block_align as u16).to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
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

fn rms(samples: &[f32]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
    (sum_sq / samples.len() as f64).sqrt()
}

// ---------------------------------------------------------------------------
// 1. Live Windows WASAPI Audio Output Tests
// ---------------------------------------------------------------------------

#[test]
fn wasapi_rejects_invalid_audio_parameters() {
    assert_eq!(
        AudioOutput::open(0, 2).unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        AudioOutput::open(7_999, 2).unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        AudioOutput::open(384_001, 2).unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        AudioOutput::open(44_100, 0).unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        AudioOutput::open(44_100, 9).unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
}

#[test]
fn wasapi_live_endpoint_probe_muted_playback_or_unavailable() {
    match AudioOutput::open(44_100, 2) {
        Ok(mut out) => {
            println!(
                "[WASAPI LIVE] Opened default audio endpoint: {} Hz, {} ch, buffer={} frames",
                out.sample_rate(),
                out.channels(),
                out.buffer_size()
            );
            assert_eq!(out.sample_rate(), 44_100);
            assert_eq!(out.channels(), 2);
            assert!(out.buffer_size() > 0);

            // Mute immediately so test audio never blasts user speakers.
            out.set_volume(0.0).expect("mute WASAPI session volume");

            let initial_avail = out.available_frames().expect("initial available frames");
            assert_eq!(initial_avail, out.buffer_size());
            assert_eq!(out.buffered_frames().expect("initial padding"), 0);

            // Reject misaligned interleaved slice.
            assert_eq!(
                out.write_frames(&[0.0f32; 3]).unwrap_err().kind(),
                ErrorKind::InvalidArgument
            );

            // Start stream (verify idempotent double-start).
            out.start().expect("WASAPI start");
            out.start().expect("WASAPI idempotent start");

            // Write silent frames + hostile NaN/Inf/over-range samples (sanitized in C++).
            let hostile = [
                f32::NAN,
                f32::INFINITY,
                f32::NEG_INFINITY,
                1e30f32,
                -1e30f32,
                0.0f32,
            ];
            let w_hostile = out
                .write_frames(&hostile)
                .expect("write sanitized hostile frames");
            assert_eq!(w_hostile, 3);

            // Decode real PCM frames from an in-memory WAV and write while muted.
            let wav = build_pcm16_wav(44_100, 2, 0.05, 440.0, 0.5);
            let mut dec = MediaDecoder::open_bytes(&wav, Some("audio/wav")).expect("open test WAV");
            let chunk = dec
                .next_audio_chunk()
                .expect("decode WAV chunk")
                .expect("expected audio chunk");
            let w_wav = out
                .write_frames(&chunk.samples)
                .expect("write decoded WAV frames");
            assert!(w_wav > 0);

            // Query buffered & available frames while running.
            let _buffered = out
                .buffered_frames()
                .expect("buffered frames while running");
            let _avail = out
                .available_frames()
                .expect("available frames while running");

            // Stop (verify idempotent double-stop), reset, and verify buffer flushed to 0.
            out.stop().expect("WASAPI stop");
            out.stop().expect("WASAPI idempotent stop");
            out.reset().expect("WASAPI reset");
            assert_eq!(out.buffered_frames().expect("padding after reset"), 0);
            assert_eq!(
                out.available_frames().expect("available after reset"),
                out.buffer_size()
            );

            // Also verify `reset()` while started works cleanly (stop -> reset -> restart).
            out.start().expect("restart after reset");
            let silent = vec![0.0f32; 256 * 2];
            let w_silent = out.write_frames(&silent).expect("write silent frames");
            assert!(w_silent > 0);
            out.reset().expect("reset while running");
            assert_eq!(
                out.buffered_frames().expect("padding after running reset"),
                0
            );
            out.stop().expect("final stop");
            // Explicit drop tests clean RAII teardown.
            drop(out);
        }
        Err(err) => {
            println!(
                "[WASAPI HEADLESS] No default audio endpoint available: {err} (kind={:?}, hr=0x{:08X})",
                err.kind(),
                err.hresult()
            );
            assert_eq!(
                err.kind(),
                ErrorKind::AudioUnavailable,
                "headless/unavailable WASAPI must yield AudioUnavailable, got: {err}"
            );
        }
    }
}

#[cfg(windows)]
#[test]
fn wasapi_sta_thread_coexistence() {
    unsafe extern "system" {
        fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
        fn CoUninitialize();
    }
    const COINIT_APARTMENTTHREADED: u32 = 0x2;

    let handle = std::thread::spawn(|| {
        // SAFETY: fresh worker thread with no prior COM init.
        let hr = unsafe { CoInitializeEx(ptr::null_mut(), COINIT_APARTMENTTHREADED) };
        assert!(hr >= 0, "STA CoInitializeEx failed: 0x{hr:08X}");

        match AudioOutput::open(48_000, 2) {
            Ok(mut out) => {
                out.set_volume(0.0).expect("mute on STA thread");
                out.start().expect("start on STA thread");
                let written = out
                    .write_frames(&[0.0f32; 64])
                    .expect("write on STA thread");
                assert_eq!(written, 32);
                out.stop().expect("stop on STA thread");
                out.reset().expect("reset on STA thread");
            }
            Err(err) => {
                assert_eq!(err.kind(), ErrorKind::AudioUnavailable);
            }
        }

        // SAFETY: balances STA CoInitializeEx above.
        unsafe { CoUninitialize() };
    });
    handle.join().expect("STA WASAPI thread panicked");
}

// ---------------------------------------------------------------------------
// 2. MediaController::pump_audio + MemoryAudioSink & NullAudioSink Tests
// ---------------------------------------------------------------------------

#[test]
fn media_controller_pump_audio_volume_mute_pause_and_seek_flush() {
    let wav = build_pcm16_wav(44_100, 2, 0.5, 440.0, 0.8);
    let mut ctrl = MediaController::new();
    ctrl.load_bytes(&wav, Some("audio/wav"))
        .expect("load stereo WAV");

    let mut sink = MemoryAudioSink::new(44_100, 2).expect("create MemoryAudioSink");

    // 1. While paused, pump_audio writes 0 frames and ensures sink is stopped.
    assert_eq!(ctrl.pump_audio(&mut sink).expect("pump while paused"), 0);
    assert!(!sink.is_started());
    assert!(sink.samples().is_empty());

    // 2. Play at full volume (1.0) and drain all decoded frames.
    ctrl.play().expect("play");
    let mut frames_full = 0usize;
    loop {
        let written = ctrl.pump_audio(&mut sink).expect("pump full volume");
        if written == 0 {
            break;
        }
        frames_full += written;
    }
    assert!(sink.is_started());
    assert_eq!(frames_full, 22_050);
    assert_eq!(sink.samples().len(), 22_050 * 2);
    assert!((sink.volume() - 1.0).abs() < 1e-6);
    let rms_full = rms(sink.samples());
    // Theoretical RMS for 0.8 * sin(wt) is 0.8 / sqrt(2) ~= 0.5657.
    assert!(
        (0.52..=0.61).contains(&rms_full),
        "unexpected full-volume RMS: {rms_full}"
    );
    assert_eq!(sink.reset_count(), 0);

    // 3. Seek back to 0.0 and lower volume to 0.5 -> flushes sink & scales samples by 0.5.
    ctrl.set_volume(0.5);
    ctrl.seek(0.0).expect("seek to 0.0");
    let mut frames_half = 0usize;
    loop {
        let written = ctrl.pump_audio(&mut sink).expect("pump half volume");
        if written == 0 {
            break;
        }
        frames_half += written;
    }
    assert_eq!(sink.reset_count(), 1, "seek must flush audio sink");
    assert_eq!(frames_half, 22_050);
    assert!((sink.volume() - 0.5).abs() < 1e-6);
    let rms_half = rms(sink.samples());
    assert!(
        ((rms_half / rms_full) - 0.5).abs() < 0.02,
        "half-volume RMS ({rms_half}) should be half of full-volume RMS ({rms_full})"
    );

    // 4. Mute -> effective_volume() becomes 0.0, seek flushes & pumped samples are silent.
    ctrl.set_muted(true);
    assert_eq!(ctrl.effective_volume(), 0.0);
    ctrl.seek(0.0).expect("seek while muted");
    let w_muted = ctrl.pump_audio(&mut sink).expect("pump while muted");
    assert!(w_muted > 0);
    assert_eq!(sink.reset_count(), 2);
    assert_eq!(sink.volume(), 0.0);
    assert!(
        sink.samples().iter().all(|&s| s == 0.0),
        "muted sink must produce exact zeros"
    );

    // 5. Pause stops pumping and stops the sink.
    ctrl.set_muted(false);
    ctrl.set_volume(1.0);
    ctrl.pause();
    let before_pause_len = sink.samples().len();
    assert_eq!(ctrl.pump_audio(&mut sink).expect("pump after pause"), 0);
    assert!(!sink.is_started());
    assert_eq!(sink.samples().len(), before_pause_len);

    // 6. Seek to 0.25s, resume, and pump -> flushes sink and re-pumps second half.
    ctrl.seek(0.25).expect("seek to 0.25s");
    ctrl.play().expect("resume after seek");
    let mut post_seek_frames = 0usize;
    loop {
        let written = ctrl.pump_audio(&mut sink).expect("pump post-seek");
        if written == 0 {
            break;
        }
        post_seek_frames += written;
    }
    assert!(sink.is_started());
    assert_eq!(sink.reset_count(), 3);
    let diff = post_seek_frames.abs_diff(11_025);
    assert!(
        diff <= 2048,
        "post-seek frame count {post_seek_frames} not near 11025"
    );
    let rms_post_seek = rms(sink.samples());
    assert!(
        (0.52..=0.61).contains(&rms_post_seek),
        "post-seek RMS {rms_post_seek} should match unmuted sine wave"
    );
}

#[test]
fn media_controller_pump_audio_preserves_all_frames_under_small_buffer_backpressure() {
    let wav = build_pcm16_wav(44_100, 2, 0.25, 440.0, 0.75);
    let mut ctrl = MediaController::new();
    ctrl.load_bytes(&wav, Some("audio/wav")).expect("load WAV");
    ctrl.play().expect("play");

    // Simulate a tiny 512-frame hardware ring buffer (~11.6 ms) so every WMF
    // chunk must be split across multiple `pump_audio` calls via `pending_audio`.
    let mut sink = MemoryAudioSink::with_max_frames(44_100, 2, 512).expect("small sink");
    let mut collected = Vec::new();
    loop {
        let written = ctrl.pump_audio(&mut sink).expect("pump into tiny buffer");
        if written == 0 {
            break;
        }
        assert!(sink.buffered_frames() <= 512);
        collected.extend_from_slice(&sink.take_samples());
    }
    assert_eq!(collected.len(), 11_025 * 2);
    let r = rms(&collected);
    assert!((0.49..=0.57).contains(&r), "unexpected RMS: {r}");
}

#[test]
fn audio_sink_sanitizes_non_finite_samples_and_null_sink_works() {
    assert_eq!(sanitize_sample(f32::NAN), 0.0);
    assert_eq!(sanitize_sample(f32::INFINITY), 0.0);
    assert_eq!(sanitize_sample(f32::NEG_INFINITY), 0.0);
    assert_eq!(sanitize_sample(4.5), 1.0);
    assert_eq!(sanitize_sample(-9.2), -1.0);
    assert_eq!(sanitize_sample(0.25), 0.25);

    let mut mem = MemoryAudioSink::new(48_000, 2).expect("mem sink");
    mem.set_volume(0.5).expect("set vol");
    let frames = mem
        .write_frames(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 2.5, -3.5, 0.5])
        .expect("write hostile samples");
    assert_eq!(frames, 3);
    assert_eq!(mem.samples(), &[0.0, 0.0, 0.0, 0.5, -0.5, 0.25]);

    // Non-finite volume clamps safely to 0.0.
    mem.set_volume(f32::NAN).expect("NaN volume");
    assert_eq!(mem.volume(), 0.0);

    // NullAudioSink drains a full WAV through MediaController cleanly.
    let wav = build_pcm16_wav(44_100, 1, 0.1, 440.0, 0.5);
    let mut ctrl = MediaController::new();
    ctrl.load_bytes(&wav, Some("audio/wav")).expect("load WAV");
    ctrl.play().expect("play");
    let mut null_sink = NullAudioSink::new(44_100, 1).expect("null sink");
    let mut total = 0usize;
    loop {
        let w = ctrl.pump_audio(&mut null_sink).expect("pump null sink");
        if w == 0 {
            break;
        }
        total += w;
    }
    assert_eq!(total, 4_410);
    assert_eq!(null_sink.total_frames_written(), 4_410);
    assert!(null_sink.is_started());
}

// ---------------------------------------------------------------------------
// 3. Pure-Rust W3C WebVTT Parser & MediaController <track> Tests
// ---------------------------------------------------------------------------

#[test]
fn webvtt_parses_mm_ss_and_hh_mm_ss_bom_crlf_blocks_ids_and_settings() {
    let vtt = concat!(
        "\u{FEFF}WEBVTT - Example Subtitle Track\r\n",
        "Kind: captions\r\n",
        "Language: en\r\n",
        "\r\n",
        "NOTE This is a single-line comment\r\n",
        "\r\n",
        "NOTE\r\n",
        "Multi-line comment with commented-out cue:\r\n",
        "00:00.000 --> 00:01.000\r\n",
        "Should be ignored!\r\n",
        "\r\n",
        "STYLE\r\n",
        "::cue {\r\n",
        "  color: yellow;\r\n",
        "}\r\n",
        "\r\n",
        "REGION\r\n",
        "id:top-bar\r\n",
        "width:40%\r\n",
        "\r\n",
        "intro-1\r\n",
        "00:01.500 --> 00:04.250 vertical:rl line:10%,start position:25%,line-left size:60% align:left region:top-bar\r\n",
        "Hello &amp; welcome!\r\n",
        "Second line.\r\n",
        "\r\n",
        "NOTES\r\n",
        "01:02:03.456 --> 01:02:05.000 vertical:lr line:-2 align:end\r\n",
        "<v Alice><b>5 &lt; 10 &gt; 2</b> &nbsp;<i>go</i> <c.hi>now</c> <01:02:04.000><u>end</u></v>\r\n",
        "\r\n",
        "100:00:00.000 --> 100:00:01.250 align:start size:80%\r\n",
        "Long duration&lrm;&rlm; &unknown;\r\n",
    );

    let track = parse_webvtt(vtt).expect("valid WebVTT with BOM, CRLF, NOTE/STYLE/REGION");
    assert_eq!(track.cues.len(), 3);

    let c0 = &track.cues[0];
    assert_eq!(c0.id.as_deref(), Some("intro-1"));
    assert!((c0.start_secs - 1.5).abs() < 1e-9);
    assert!((c0.end_secs - 4.25).abs() < 1e-9);
    assert_eq!(c0.text, "Hello &amp; welcome!\nSecond line.");
    assert_eq!(c0.plain_text(), "Hello & welcome!\nSecond line.");
    assert_eq!(c0.settings.vertical, WritingDirection::VerticalRl);
    assert_eq!(c0.settings.line, CueLine::Percentage(10.0));
    assert_eq!(c0.settings.position, Some(25.0));
    assert!((c0.settings.size - 60.0).abs() < 1e-9);
    assert_eq!(c0.settings.align, CueAlign::Left);
    assert_eq!(c0.settings.region.as_deref(), Some("top-bar"));

    let c1 = &track.cues[1];
    // Cue ID "NOTES" must NOT be mistaken for a NOTE comment block.
    assert_eq!(c1.id.as_deref(), Some("NOTES"));
    assert!((c1.start_secs - 3723.456).abs() < 1e-9);
    assert!((c1.end_secs - 3725.0).abs() < 1e-9);
    assert_eq!(c1.settings.vertical, WritingDirection::VerticalLr);
    assert_eq!(c1.settings.line, CueLine::LineNumber(-2.0));
    assert_eq!(c1.settings.align, CueAlign::End);
    assert_eq!(c1.plain_text(), "5 < 10 > 2 \u{00A0}go now end");

    let c2 = &track.cues[2];
    assert_eq!(c2.id, None);
    assert!((c2.start_secs - 360_000.0).abs() < 1e-9);
    assert!((c2.end_secs - 360_001.25).abs() < 1e-9);
    assert_eq!(c2.settings.align, CueAlign::Start);
    assert!((c2.settings.size - 80.0).abs() < 1e-9);
    assert_eq!(c2.plain_text(), "Long duration\u{200E}\u{200F} &unknown;");
}

#[test]
fn webvtt_handles_lone_cr_overlapping_cues_and_half_open_intervals() {
    let vtt = "WEBVTT\r\r00:01.000 --> 00:05.000\rFirst\r\r00:03.000 --> 00:06.000\rSecond\r\r00:05.000 --> 00:08.000\rThird";
    let track = parse_webvtt(vtt).expect("lone CR WebVTT");
    assert_eq!(track.cues.len(), 3);

    assert!(track.active_cues_at(0.999).is_empty());
    assert_eq!(
        track
            .active_cues_at(1.0)
            .iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>(),
        vec!["First"]
    );
    // Overlap at t=3.5: First & Second both active.
    assert_eq!(
        track
            .active_cues_at(3.5)
            .iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>(),
        vec!["First", "Second"]
    );
    // Half-open [start, end): at t=5.0 First has ended, Second & Third are active.
    assert_eq!(
        track
            .active_cues_at(5.0)
            .iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>(),
        vec!["Second", "Third"]
    );
    assert!(track.active_cues_at(8.0).is_empty());
    assert!(track.active_cues_at(f64::NAN).is_empty());
    assert!(track.active_cues_at(f64::INFINITY).is_empty());
}

#[test]
fn webvtt_strip_markup_does_not_strip_unescaped_entities_and_handles_unclosed_tags() {
    // `&lt;b&gt;` must decode to literal `<b>`, not get stripped as a tag.
    assert_eq!(
        strip_cue_markup("&lt;b&gt;literal&lt;/b&gt;"),
        "<b>literal</b>"
    );
    assert_eq!(
        strip_cue_markup("<v Mary>Hi <c.yellow.bg>there</c> &amp; all</v>"),
        "Hi there & all"
    );
    assert_eq!(strip_cue_markup("Hello <unclosed tag"), "Hello ");
    assert_eq!(strip_cue_markup("No tags at all"), "No tags at all");
}

#[test]
fn webvtt_rejects_missing_header_and_discards_malformed_timestamps() {
    // Missing or invalid WEBVTT signatures -> Err(BadMedia)
    for bad in [
        "",
        "   ",
        "webvtt\n\n00:00.000 --> 00:01.000\nLower",
        "WEBVTTX\n\n00:00.000 --> 00:01.000\nBadSig",
        "WEBVTT:\n\n00:00.000 --> 00:01.000\nColon",
        "1\n00:00:00,000 --> 00:00:01,000\nSRT",
    ] {
        assert_eq!(
            parse_webvtt(bad).unwrap_err().kind(),
            ErrorKind::BadMedia,
            "expected BadMedia for header: {bad:?}"
        );
    }

    // Minimal valid headers (EOF, space, tab)
    assert!(parse_webvtt("WEBVTT").expect("EOF header").cues.is_empty());
    assert!(
        parse_webvtt("WEBVTT ")
            .expect("space header")
            .cues
            .is_empty()
    );
    assert!(
        parse_webvtt("WEBVTT\tTitle")
            .expect("tab header")
            .cues
            .is_empty()
    );

    // Direct timestamp validation
    assert_eq!(parse_timestamp("00:00.000"), Some(0.0));
    assert_eq!(parse_timestamp("59:59.999"), Some(3599.999));
    assert_eq!(parse_timestamp("01:02:03.456"), Some(3723.456));
    assert_eq!(parse_timestamp("123:45:56.789"), Some(445_556.789));
    for bad_ts in [
        "",
        "60:00.000",
        "00:60.000",
        "00:60:00.000",
        "00:00:60.000",
        "1:02:03.456",
        "00:01.5",
        "00:01.50",
        "00:01.5000",
        "00:01,500",
        "-00:01.000",
        "00:01:02:03.456",
        "aa:bb.ccc",
    ] {
        assert_eq!(
            parse_timestamp(bad_ts),
            None,
            "malformed timestamp must be rejected: {bad_ts:?}"
        );
    }

    // Malformed cues in a track are discarded cleanly while valid cues survive.
    let mixed = concat!(
        "WEBVTT\n\n",
        "00:60.000 --> 00:61.000\nBad seconds\n\n",
        "00:05.000 --> 00:02.000\nEnd before start\n\n",
        "1:00:00.000 --> 1:00:01.000\nOne digit hour\n\n",
        "00:01.12 --> 00:02.000\nTwo digit millis\n\n",
        "00:02.000 --> 00:03.000\nValid survivor\n",
    );
    let track = parse_webvtt(mixed).expect("mixed valid/invalid cues");
    assert_eq!(track.cues.len(), 1);
    assert_eq!(track.cues[0].text, "Valid survivor");
}

#[test]
fn webvtt_hostile_huge_and_garbage_inputs_are_bounded_and_panic_free() {
    // Exceeding MAX_VTT_BYTES -> TooLarge
    let mut oversized = String::with_capacity(MAX_VTT_BYTES + 16);
    oversized.push_str("WEBVTT\n\n");
    while oversized.len() <= MAX_VTT_BYTES {
        oversized.push_str("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
    }
    assert_eq!(
        parse_webvtt(&oversized).unwrap_err().kind(),
        ErrorKind::TooLarge
    );
    drop(oversized);

    // Embedded NULs replaced with U+FFFD without panicking.
    let with_nuls = "WEBVTT\n\nid\0x\n00:00.000 --> 00:01.000\nHi\0there\0";
    let t = parse_webvtt(with_nuls).expect("NUL replacement");
    assert_eq!(t.cues.len(), 1);
    assert_eq!(t.cues[0].id.as_deref(), Some("id\u{FFFD}x"));
    assert_eq!(t.cues[0].text, "Hi\u{FFFD}there\u{FFFD}");

    // Deterministic garbage payload after WEBVTT header never panics.
    let mut garbage = String::from("WEBVTT\n\n");
    let mut rng = 0xCAFE_BABE_1234_5678u64;
    let alphabet = b"0123456789:.-><&;\r\n \tNOTE STYLE REGION abcdefghijklmnopqrstuvwxyz";
    for _ in 0..16_384 {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
        let idx = ((rng >> 33) as usize) % alphabet.len();
        garbage.push(alphabet[idx] as char);
    }
    let _ = parse_webvtt(&garbage);

    // Exceeding MAX_VTT_CUES -> TooLarge (each cue is ~26 bytes -> ~2.6 MiB < 8 MiB).
    let cue_line = "00:00.000 --> 00:01.000\na\n\n";
    let mut too_many = String::with_capacity(16 + (MAX_VTT_CUES + 1) * cue_line.len());
    too_many.push_str("WEBVTT\n\n");
    for _ in 0..=MAX_VTT_CUES {
        too_many.push_str(cue_line);
    }
    assert!(too_many.len() <= MAX_VTT_BYTES);
    assert_eq!(
        parse_webvtt(&too_many).unwrap_err().kind(),
        ErrorKind::TooLarge
    );
}

#[test]
fn media_controller_text_tracks_and_active_cues_respect_mode_and_clock() {
    let wav = build_pcm16_wav(44_100, 1, 1.0, 440.0, 0.5);
    let mut ctrl = MediaController::new();
    ctrl.load_bytes(&wav, Some("audio/wav"))
        .expect("load 1s WAV");

    let en_vtt = concat!(
        "WEBVTT\n\n",
        "00:00.100 --> 00:00.500\n<b>Hello</b>\n\n",
        "00:00.400 --> 00:00.900\n<v Bob>World &amp; Friends</v>\n",
    );
    let es_vtt = "WEBVTT\n\n00:00.100 --> 00:00.800\nHola\n";

    let idx_en = ctrl
        .add_text_track(
            TextTrack::from_webvtt(
                TextTrackKind::Subtitles,
                "English",
                "en",
                TextTrackMode::Showing,
                en_vtt,
            )
            .expect("parse EN VTT"),
        )
        .expect("add EN track");
    let idx_es = ctrl
        .add_text_track(
            TextTrack::from_webvtt(
                TextTrackKind::Captions,
                "Spanish",
                "es",
                TextTrackMode::Hidden,
                es_vtt,
            )
            .expect("parse ES VTT"),
        )
        .expect("add ES track");
    let _idx_disabled = ctrl
        .add_text_track(
            TextTrack::from_webvtt(
                TextTrackKind::Descriptions,
                "Disabled",
                "en",
                TextTrackMode::Disabled,
                en_vtt,
            )
            .expect("parse disabled VTT"),
        )
        .expect("add disabled track");

    assert_eq!(idx_en, 0);
    assert_eq!(idx_es, 1);
    assert_eq!(ctrl.text_tracks().len(), 3);
    assert_eq!(
        TextTrackKind::from_html_attr("CAPTIONS"),
        TextTrackKind::Captions
    );
    assert_eq!(
        TextTrackKind::from_html_attr("unknown"),
        TextTrackKind::Subtitles
    );
    assert_eq!(
        TextTrackMode::from_html_attr("showing"),
        Some(TextTrackMode::Showing)
    );
    assert_eq!(TextTrackMode::from_html_attr("bogus"), None);

    // At t = 0.0, no active cues.
    assert!(ctrl.active_cues().is_empty());

    // Advance to t = 0.45s: both EN cues overlap; ES (Hidden) & Disabled excluded.
    ctrl.play().expect("play");
    ctrl.advance(0.45).expect("advance to 0.45s");
    let texts: Vec<String> = ctrl.active_cues().iter().map(|c| c.plain_text()).collect();
    assert_eq!(texts, vec!["Hello", "World & Friends"]);

    // Toggle ES track to Showing -> now both EN and ES cues appear!
    ctrl.text_tracks_mut()[idx_es].mode = TextTrackMode::Showing;
    let texts_both: Vec<String> = ctrl.active_cues().iter().map(|c| c.plain_text()).collect();
    assert_eq!(texts_both, vec!["Hello", "World & Friends", "Hola"]);

    // Seek to t = 0.60s -> first EN cue ended, second EN cue + ES cue remain active.
    ctrl.seek(0.60).expect("seek to 0.60s");
    let texts_post_seek: Vec<String> = ctrl.active_cues().iter().map(|c| c.plain_text()).collect();
    assert_eq!(texts_post_seek, vec!["World & Friends", "Hola"]);

    // Hidden track still exposes active cues via `TextTrack::active_cues_at`, whereas Disabled does not.
    ctrl.text_tracks_mut()[idx_es].mode = TextTrackMode::Hidden;
    assert_eq!(ctrl.text_tracks()[idx_es].active_cues_at(0.60).len(), 1);
    assert!(ctrl.text_tracks()[2].active_cues_at(0.45).is_empty());

    ctrl.clear_text_tracks();
    assert!(ctrl.text_tracks().is_empty());

    // Enforce bounded text track cap (64 tracks max).
    for i in 0..64 {
        ctrl.add_text_track(TextTrack::new(
            TextTrackKind::Subtitles,
            format!("t{i}"),
            "en",
            TextTrackMode::Disabled,
            Vec::new(),
        ))
        .expect("within 64-track limit");
    }
    assert_eq!(
        ctrl.add_text_track(TextTrack::new(
            TextTrackKind::Subtitles,
            "overflow",
            "en",
            TextTrackMode::Disabled,
            Vec::new(),
        ))
        .unwrap_err()
        .kind(),
        ErrorKind::TooLarge
    );
}

#[test]
fn wasapi_live_mono_resample_and_media_controller_pump_muted() {
    let wav = build_pcm16_wav(22_050, 1, 0.08, 440.0, 0.5);
    let mut ctrl = MediaController::new();
    ctrl.load_bytes(&wav, Some("audio/wav"))
        .expect("load 22.05kHz mono WAV");
    ctrl.set_muted(true);
    ctrl.play().expect("play muted WAV");

    match AudioOutput::open(22_050, 1) {
        Ok(mut out) => {
            println!(
                "[WASAPI LIVE MONO] Opened 22050 Hz mono resampled endpoint: buffer={} frames",
                out.buffer_size()
            );
            let written = ctrl
                .pump_audio(&mut out)
                .expect("pump muted WAV into live WASAPI AudioOutput");
            assert!(written > 0);
            ctrl.pause();
            assert_eq!(ctrl.pump_audio(&mut out).expect("pump paused WASAPI"), 0);
            ctrl.seek(0.0).expect("seek WAV");
            ctrl.play().expect("resume WAV");
            let post_seek = ctrl
                .pump_audio(&mut out)
                .expect("pump post-seek muted WAV into live WASAPI");
            assert!(post_seek > 0);
            ctrl.pause();
            assert_eq!(ctrl.pump_audio(&mut out).expect("stop WASAPI"), 0);
        }
        Err(err) => {
            println!(
                "[WASAPI HEADLESS MONO] Audio unavailable: {err} (kind={:?})",
                err.kind()
            );
            assert_eq!(err.kind(), ErrorKind::AudioUnavailable);
        }
    }
}

#[test]
fn webvtt_header_immediate_cue_adjacent_cues_and_invalid_settings_ignored() {
    let immediate = "WEBVTT\n00:00.000 --> 00:01.000\nImmediate\n00:01.000 --> 00:02.000 line:150% size:-5% position:NaN% align:diagonal vertical:up badtoken\nNext";
    let track = parse_webvtt(immediate).expect("immediate & adjacent cues");
    assert_eq!(track.cues.len(), 2);
    assert_eq!(track.cues[0].text, "Immediate");
    assert_eq!(track.cues[1].text, "Next");
    // All malformed settings were ignored, preserving defaults.
    assert_eq!(
        track.cues[1].settings.vertical,
        WritingDirection::Horizontal
    );
    assert_eq!(track.cues[1].settings.line, CueLine::Auto);
    assert_eq!(track.cues[1].settings.position, None);
    assert!((track.cues[1].settings.size - 100.0).abs() < 1e-9);
    assert_eq!(track.cues[1].settings.align, CueAlign::Center);
}
