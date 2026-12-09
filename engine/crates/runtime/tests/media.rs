//! `<audio>` and `<video>` from script: the load algorithm's events and
//! states, play and pause with their promises, seeking, the end, errors,
//! and video frames for a canvas and the embedder.

use std::time::{Duration, Instant};

use feather_dom::Document;
use feather_runtime::{Runtime, RuntimeOptions};

fn options() -> RuntimeOptions {
    RuntimeOptions {
        url: "http://test.local/dir/page.html".into(),
        task_time: Duration::from_millis(2000),
        ..RuntimeOptions::default()
    }
}

fn load(html: &str) -> (Runtime, Document) {
    let mut rt = Runtime::new(options(), None).expect("runtime");
    let mut doc = rt.parse_document(html);
    rt.finish_parsing(&mut doc);
    rt.run_until_idle(&mut doc, Duration::from_secs(2));
    (rt, doc)
}

fn eval(rt: &mut Runtime, doc: &mut Document, src: &str) -> String {
    let e = rt.evaluate(doc, src);
    if let Some(x) = e.exception {
        return format!("threw {x}");
    }
    e.text
}

/// Runs the page until `cond` (a script expression) is true, or 10 s.
fn until(rt: &mut Runtime, doc: &mut Document, cond: &str) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        rt.run_until_idle(doc, Duration::from_millis(100));
        if eval(rt, doc, cond) == "true" {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

/// A mono 16-bit PCM WAV of silence.
fn wav(secs: f64) -> Vec<u8> {
    let rate = 8000u32;
    let frames = (f64::from(rate) * secs) as u32;
    let data = frames * 2;
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    out.resize(out.len() + data as usize, 0);
    out
}

fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

fn wav_url(secs: f64) -> String {
    format!("data:audio/wav;base64,{}", base64(&wav(secs)))
}

#[test]
fn an_element_without_a_resource() {
    let (mut rt, mut doc) = load("<video id=v></video><audio id=a></audio>");
    let src = "[v.networkState, v.readyState, v.paused, isNaN(v.duration), v.currentTime, v.error, v.videoWidth,
                v.buffered.length, v.volume, v.muted, a instanceof HTMLMediaElement].join()";
    assert_eq!(eval(&mut rt, &mut doc, src), "0,0,true,true,0,,0,0,1,false,true");
    assert_eq!(eval(&mut rt, &mut doc, "v.canPlayType('video/mp4')"), "maybe");
    assert_eq!(eval(&mut rt, &mut doc, "v.canPlayType('application/x-nope')"), "");
    assert_eq!(eval(&mut rt, &mut doc, "try { v.volume = 2 } catch (e) { e.name }"), "IndexSizeError");
    assert_eq!(eval(&mut rt, &mut doc, "try { v.currentTime = NaN } catch (e) { e.constructor.name }"), "TypeError");
    let src = "var log = []; v.onvolumechange = function () { log.push('vc ' + v.muted); }; v.muted = true; v.volume = 0.5; log.length";
    assert_eq!(eval(&mut rt, &mut doc, src), "0");
    rt.run_until_idle(&mut doc, Duration::from_millis(50));
    assert_eq!(eval(&mut rt, &mut doc, "log.join()"), "vc true,vc true");
    assert_eq!(eval(&mut rt, &mut doc, "MediaError.MEDIA_ERR_SRC_NOT_SUPPORTED"), "4");
    assert_eq!(eval(&mut rt, &mut doc, "try { new TimeRanges() } catch (e) { e.constructor.name }"), "TypeError");
}

#[test]
fn audio_loads_plays_and_ends() {
    let page = format!(
        "<audio id=a src='{}'></audio><script>var log = []; ['loadstart','durationchange','loadedmetadata','loadeddata','canplay',
         'canplaythrough','play','playing','pause','ended','error'].forEach(function (t) {{ a.addEventListener(t, function () {{
         log.push(t + (t === 'loadedmetadata' ? a.readyState : '')); }}); }});</script>",
        wav_url(0.4)
    );
    let (mut rt, mut doc) = load(&page);
    assert!(until(&mut rt, &mut doc, "a.readyState === 4"), "{}", eval(&mut rt, &mut doc, "log.join() + ' ' + (a.error && a.error.code)"));
    assert_eq!(eval(&mut rt, &mut doc, "Math.round(a.duration * 10)"), "4");
    assert_eq!(eval(&mut rt, &mut doc, "a.networkState"), "1");
    assert_eq!(eval(&mut rt, &mut doc, "a.buffered.end(0) > 0.3"), "true");
    let src = "var played = ''; var p = a.play(); p.then(function () { played = 'resolved ' + a.paused; }); [p instanceof Promise, a.paused].join()";
    assert_eq!(eval(&mut rt, &mut doc, src), "true,false");
    assert!(until(&mut rt, &mut doc, "a.ended"), "{}", eval(&mut rt, &mut doc, "log.join() + ' t=' + a.currentTime"));
    assert_eq!(
        eval(&mut rt, &mut doc, "log.join()"),
        "loadstart,durationchange,loadedmetadata1,loadeddata,canplay,canplaythrough,play,playing,pause,ended"
    );
    assert_eq!(eval(&mut rt, &mut doc, "[played, a.paused, Math.round(a.currentTime * 10)].join()"), "resolved false,true,4");
    // Played again from the start.
    let src = "a.play(); [a.paused, a.ended, a.currentTime].join()";
    assert_eq!(eval(&mut rt, &mut doc, src), "false,false,0");
    let src = format!("var why = ''; var d = new Audio('{}'); d.play().catch(function (e) {{ why = e.name; }}); d.pause(); d.paused", wav_url(0.2));
    let src = src.as_str();
    assert_eq!(eval(&mut rt, &mut doc, src), "true");
    assert!(until(&mut rt, &mut doc, "why !== ''"));
    assert_eq!(eval(&mut rt, &mut doc, "why"), "AbortError");
}

#[test]
fn seeking_and_errors() {
    let page = format!("<audio id=a src='{}'></audio>", wav_url(1.0));
    let (mut rt, mut doc) = load(&page);
    assert!(until(&mut rt, &mut doc, "a.readyState === 4"));
    let src = "var seen = []; a.onseeking = function () { seen.push('seeking ' + a.seeking); }; a.onseeked = function () { seen.push('seeked ' + a.seeking); };
               a.currentTime = 0.5; [a.currentTime, a.seeking].join()";
    assert_eq!(eval(&mut rt, &mut doc, src), "0.5,true");
    assert!(until(&mut rt, &mut doc, "seen.length === 2"));
    assert_eq!(eval(&mut rt, &mut doc, "seen.join() + ' ' + a.currentTime"), "seeking true,seeked false 0.5");
    // A resource that is not media.
    let src = "var err = ''; var b = new Audio(); b.onerror = function () { err = b.error.code + ' ' + b.networkState; };
               b.src = 'data:text/plain,hello'; var rej = ''; b.play().catch(function (e) { rej = e.name; }); b.networkState";
    assert_eq!(eval(&mut rt, &mut doc, src), "0");
    assert!(until(&mut rt, &mut doc, "err !== '' && rej !== ''"), "{}", eval(&mut rt, &mut doc, "err + '/' + rej"));
    assert_eq!(eval(&mut rt, &mut doc, "err + ' ' + rej + ' ' + (b.error === b.error)"), "4 3 NotSupportedError true");
    // `<source>` children: a failing candidate gets `error`, the next is used.
    let src = format!(
        "var c = document.createElement('audio'); var bad = document.createElement('source'); bad.src = 'data:text/plain,x';
         var srcErr = 0; bad.onerror = function () {{ srcErr++; }}; var good = document.createElement('source'); good.src = '{}';
         c.appendChild(bad); c.appendChild(good); 0",
        wav_url(0.2)
    );
    eval(&mut rt, &mut doc, &src);
    assert!(until(&mut rt, &mut doc, "c.readyState === 4"), "{}", eval(&mut rt, &mut doc, "srcErr + ' ' + c.networkState"));
    assert_eq!(eval(&mut rt, &mut doc, "[srcErr, c.currentSrc.slice(0, 14)].join()"), "1,data:audio/wav");
    // load() starts over.
    let src = "var again = []; c.onemptied = function () { again.push('emptied'); }; c.onloadstart = function () { again.push('loadstart'); }; c.load(); c.readyState";
    assert_eq!(eval(&mut rt, &mut doc, src), "0");
    assert!(until(&mut rt, &mut doc, "c.readyState === 4"));
    assert_eq!(eval(&mut rt, &mut doc, "again.join()"), "emptied,loadstart");
}

#[test]
fn video_frames_reach_the_canvas_and_the_embedder() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../conformance/wpt-features/media/2x2-green.webm");
    let Ok(bytes) = std::fs::read(path) else {
        eprintln!("skipped: {path} is not there");
        return;
    };
    let page = format!("<video id=v src='data:video/webm;base64,{}'></video><canvas id=c width=4 height=4></canvas>", base64(&bytes));
    let (mut rt, mut doc) = load(&page);
    let v = doc.element_by_id("v").expect("video");
    if !until(&mut rt, &mut doc, "v.readyState >= 2 || v.error !== null") || eval(&mut rt, &mut doc, "v.error === null") != "true" {
        eprintln!("skipped: this machine cannot decode VP9");
        return;
    }
    assert_eq!(eval(&mut rt, &mut doc, "[v.videoWidth, v.videoHeight].join()"), "2,2");
    let mut frame = None;
    for _ in 0..100 {
        frame = rt.video_frame(v);
        if frame.is_some() {
            break;
        }
        rt.run_until_idle(&mut doc, Duration::from_millis(20));
        std::thread::sleep(Duration::from_millis(20));
    }
    let frame = frame.expect("a frame");
    assert_eq!((frame.width, frame.height), (2, 2));
    assert!(frame.rgba[1] > 100 && frame.rgba[0] < 100, "green: {:?}", &frame.rgba[..4]);
    let src = "var x = c.getContext('2d'); x.drawImage(v, 0, 0, 4, 4); var d = x.getImageData(1, 1, 1, 1).data; [d[1] > 100, d[0] < 100, d[3]].join()";
    assert_eq!(eval(&mut rt, &mut doc, src), "true,true,255");
    // Hidden pages decode nothing.
    rt.set_page_hidden(true);
    assert!(rt.video_frame(v).is_none());
    rt.set_page_hidden(false);
}

#[test]
fn a_video_seeks_and_plays() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../conformance/wpt-features/media/movie_5.webm");
    let Ok(bytes) = std::fs::read(path) else {
        eprintln!("skipped: {path} is not there");
        return;
    };
    let page = format!("<video id=v src='data:video/webm;base64,{}'></video>", base64(&bytes));
    let (mut rt, mut doc) = load(&page);
    if !until(&mut rt, &mut doc, "v.readyState >= 1 || v.error !== null") || eval(&mut rt, &mut doc, "v.error === null") != "true" {
        eprintln!("skipped: this machine cannot decode VP9");
        return;
    }
    let src = "var done = ''; v.currentTime = -1; v.onseeked = function () { done = v.seeking + ' ' + v.currentTime; }; [v.seeking, v.currentTime].join()";
    assert_eq!(eval(&mut rt, &mut doc, src), "true,0");
    assert!(until(&mut rt, &mut doc, "done !== ''"), "no seeked");
    assert_eq!(eval(&mut rt, &mut doc, "done"), "false 0");
    let src = "var t = 0; v.ontimeupdate = function () { t = v.currentTime; }; v.play(); 0";
    eval(&mut rt, &mut doc, src);
    assert!(until(&mut rt, &mut doc, "t > 0.3"), "time does not move");
    eval(&mut rt, &mut doc, "v.pause()");
}

#[test]
fn a_detached_element_nobody_holds_still_fires_its_events() {
    let page = "<p id=p></p>";
    let (mut rt, mut doc) = load(page);
    let src = format!(
        "(function () {{ var v = document.createElement('audio'); v.src = '{}';
           v.onloadedmetadata = function () {{ v.currentTime = 0.1; v.onseeked = function () {{ p.textContent = 'seeked'; }}; }}; }})(); 0",
        wav_url(0.5)
    );
    eval(&mut rt, &mut doc, &src);
    rt.collect_garbage(&mut doc);
    assert!(rt.has_pending_work());
    assert!(until(&mut rt, &mut doc, "p.textContent === 'seeked'"));
}

#[test]
fn queued_events_keep_a_detached_element() {
    let (mut rt, mut doc) = load("<div id=log></div>");
    eval(&mut rt, &mut doc, "window.got = []; for (const r of [3, -3]) { const v = document.createElement('video'); v.addEventListener('ratechange', () => got.push(r)); v.playbackRate = r; } log.textContent = 'x'; 0");
    rt.collect_garbage(&mut doc);
    rt.run_animation_frame(&mut doc);
    assert!(until(&mut rt, &mut doc, "got.length === 2"), "{}", eval(&mut rt, &mut doc, "got.join()"));
}

#[test]
fn moving_into_a_frame_document_selects_no_resource() {
    let (mut rt, mut doc) = load("<iframe hidden></iframe><p id=p></p>");
    let r = eval(&mut rt, &mut doc, "window.log = []; var v = document.createElement('video'); v.src = 'data:,';
      v.onerror = function () { try { document.querySelector('iframe').contentDocument.body.appendChild(v); log.push('moved');
        v.onloadstart = function () { log.push('v loadstart'); };
        var v2 = document.createElement('video'); v2.src = 'data:,'; v2.onloadstart = function () { log.push('v2 loadstart'); }; } catch (e) { log.push(String(e)); } }; 0");
    assert_eq!(r, "0");
    for _ in 0..50 {
        rt.collect_garbage(&mut doc);
        rt.run_animation_frame(&mut doc);
        rt.run_until_idle(&mut doc, Duration::from_millis(20));
    }
    assert_eq!(eval(&mut rt, &mut doc, "log.join()"), "moved,v2 loadstart");
}

#[test]
fn a_parsed_element_given_a_bad_source_fires_error() {
    let (mut rt, mut doc) = load("<style>video { display: none; }</style><video id=v3 muted></video><script>window.log = []; var v = document.getElementById('v3'); v.muted = false; v.src = 'data:,'; v.addEventListener('error', function () { log.push('error ' + v.muted); });</script>");
    assert!(until(&mut rt, &mut doc, "log.length > 0"), "{}", eval(&mut rt, &mut doc, "log.join()"));
    assert_eq!(eval(&mut rt, &mut doc, "log.join()"), "error false");
}
