//! `<img>` natural dimensions, `width`/`height`, `complete`, and `load`/`error`
//! events for parser-inserted and dynamically updated images loaded via
//! `ScriptLoader` (with no `Fetcher`), legacy UTF-8-only `ScriptLoader`, and
//! `Runtime::set_image_dimensions`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use feather_dom::Document;
use feather_runtime::{Runtime, RuntimeOptions, ScriptLoader};

fn options() -> RuntimeOptions {
    RuntimeOptions {
        url: "http://127.0.0.1:8080/index.html".into(),
        task_time: Duration::from_millis(2000),
        ..RuntimeOptions::default()
    }
}

fn make_png(width: u32, height: u32, rgba_pixel: [u8; 4]) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((width as usize) * (height as usize) * 4);
    for _ in 0..(width as usize) * (height as usize) {
        rgba.extend_from_slice(&rgba_pixel);
    }
    feather_gfx::encode_rgba_png(width, height, &rgba).expect("encode test png")
}

/// Binary-capable `ScriptLoader` (overrides `fetch_bytes`) with no `Fetcher`.
struct BinaryMapLoader {
    assets: HashMap<String, Vec<u8>>,
    requests: Arc<Mutex<Vec<String>>>,
}

impl BinaryMapLoader {
    fn new(assets: HashMap<String, Vec<u8>>) -> (Self, Arc<Mutex<Vec<String>>>) {
        let requests = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                assets,
                requests: Arc::clone(&requests),
            },
            requests,
        )
    }
}

impl ScriptLoader for BinaryMapLoader {
    fn fetch(&mut self, url: &str) -> Result<String, String> {
        self.requests.lock().expect("lock").push(url.to_string());
        let bytes = self
            .assets
            .get(url)
            .ok_or_else(|| format!("404 not found: {url}"))?;
        Ok(String::from_utf8_lossy(bytes).into_owned())
    }

    fn fetch_bytes(&mut self, url: &str) -> Option<Result<Vec<u8>, String>> {
        self.requests.lock().expect("lock").push(url.to_string());
        Some(
            self.assets
                .get(url)
                .cloned()
                .ok_or_else(|| format!("404 not found: {url}")),
        )
    }
}

/// Legacy UTF-8-only `ScriptLoader` (does NOT override `fetch_bytes`, mirrors
/// `BrokerScriptLoader` / `PageScriptLoader` using `String::from_utf8_lossy`).
struct LossyTextLoader {
    assets: HashMap<String, Vec<u8>>,
}

impl ScriptLoader for LossyTextLoader {
    fn fetch(&mut self, url: &str) -> Result<String, String> {
        let bytes = self
            .assets
            .get(url)
            .ok_or_else(|| format!("blocked or missing: {url}"))?;
        Ok(String::from_utf8_lossy(bytes).into_owned())
    }
}

fn settle(rt: &mut Runtime, doc: &mut Document) {
    for _ in 0..20 {
        rt.run_until_idle(doc, Duration::from_secs(2));
        if !rt.has_pending_work() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn eval(rt: &mut Runtime, doc: &mut Document, src: &str) -> String {
    let e = rt.evaluate(doc, src);
    if let Some(x) = e.exception {
        return format!("threw {x}");
    }
    e.text
}

#[test]
fn parser_inserted_img_via_script_loader_without_fetcher_reports_natural_dimensions() {
    let logo_png = make_png(200, 150, [34, 102, 204, 255]);
    let mut assets = HashMap::new();
    assets.insert("http://127.0.0.1:8080/logo.png".into(), logo_png.clone());
    let (loader, requests) = BinaryMapLoader::new(assets);

    let mut rt = Runtime::new(options(), Some(Box::new(loader))).expect("runtime");
    let html = r#"<!doctype html>
        <img id="logo" src="/logo.png" alt="logo">
        <img id="sized" src="/logo.png" width="64" height="48">
        <img id="tracker" src="http://doubleclick.net/pixel.gif" width="1" height="1">
        <img id="empty">
        <canvas id="c" width="20" height="20"></canvas>
    "#;
    let mut doc = rt.parse_document(html);
    rt.finish_parsing(&mut doc);
    settle(&mut rt, &mut doc);

    // Header-only probe: naturalWidth/naturalHeight/width/height/complete all populated
    // without eagerly decoding full 200x150x4 = 120,000 RGBA bytes.
    assert_eq!(
        eval(
            &mut rt,
            &mut doc,
            "[logo.naturalWidth, logo.naturalHeight, logo.width, logo.height, logo.complete].join(',')"
        ),
        "200,150,200,150,true"
    );
    assert!(
        rt.stats().image_bytes < 200 * 150 * 4,
        "naturalWidth should probe header without decoding full RGBA pixels (image_bytes={})",
        rt.stats().image_bytes
    );

    // Explicit HTML width/height attributes take precedence over natural size for `.width`/`.height`,
    // while `naturalWidth`/`naturalHeight` still report the intrinsic pixel size.
    assert_eq!(
        eval(
            &mut rt,
            &mut doc,
            "[sized.naturalWidth, sized.naturalHeight, sized.width, sized.height, sized.complete].join(',')"
        ),
        "200,150,64,48,true"
    );

    // Failed/blocked image stays 0x0 and complete === true without hanging.
    assert_eq!(
        eval(
            &mut rt,
            &mut doc,
            "[tracker.naturalWidth, tracker.naturalHeight, tracker.width, tracker.height, tracker.complete].join(',')"
        ),
        "0,0,1,1,true"
    );

    // Image with no `src` is 0x0 and complete === true.
    assert_eq!(
        eval(
            &mut rt,
            &mut doc,
            "[empty.naturalWidth, empty.naturalHeight, empty.width, empty.height, empty.complete].join(',')"
        ),
        "0,0,0,0,true"
    );

    // Canvas drawImage lazily decodes full RGBA pixels on demand from the probed entry.
    assert_eq!(
        eval(
            &mut rt,
            &mut doc,
            "var ctx = c.getContext('2d'); ctx.drawImage(logo, 0, 0, 20, 20); Array.from(ctx.getImageData(10, 10, 1, 1).data).join(',')"
        ),
        "34,102,204,255"
    );
    assert_eq!(rt.stats().image_bytes, 200 * 150 * 4);

    // `/logo.png` was fetched once and shared by both `#logo` and `#sized`.
    let logo_fetches = requests
        .lock()
        .expect("lock")
        .iter()
        .filter(|u| u.as_str() == "http://127.0.0.1:8080/logo.png")
        .count();
    assert_eq!(logo_fetches, 1, "shared URL should only be fetched once");
}

#[test]
fn legacy_utf8_only_script_loader_probes_png_natural_dimensions() {
    // Reproduces the exact B4 AppContainer worker scenario where `Fetcher` is None
    // and `BrokerScriptLoader` only implements UTF-8 `ScriptLoader::fetch`.
    let logo_png = make_png(64, 64, [238, 170, 34, 255]);
    let mut assets = HashMap::new();
    assets.insert("http://127.0.0.1:8080/logo.png".into(), logo_png);
    let loader = LossyTextLoader { assets };

    let mut rt = Runtime::new(options(), Some(Box::new(loader))).expect("runtime");
    let html = r#"<!doctype html>
        <img id="logo" src="/logo.png" width="64" height="64" alt="logo">
        <img id="tracker" src="http://doubleclick.net/pixel.gif" width="1" height="1" alt="">
    "#;
    let mut doc = rt.parse_document(html);
    rt.finish_parsing(&mut doc);
    settle(&mut rt, &mut doc);

    assert_eq!(
        eval(
            &mut rt,
            &mut doc,
            "[logo.naturalWidth, logo.naturalHeight, logo.complete].join(',')"
        ),
        "64,64,true"
    );
    assert_eq!(
        eval(
            &mut rt,
            &mut doc,
            "[tracker.naturalWidth, tracker.naturalHeight, tracker.complete].join(',')"
        ),
        "0,0,true"
    );
}

#[test]
fn parser_and_dynamic_images_fire_load_and_error_events_in_order() {
    let png_a = make_png(32, 16, [0, 200, 0, 255]);
    let png_b = make_png(48, 24, [200, 0, 0, 255]);
    let mut assets = HashMap::new();
    assets.insert("http://127.0.0.1:8080/a.png".into(), png_a);
    assets.insert("http://127.0.0.1:8080/b.png".into(), png_b);
    let (loader, requests) = BinaryMapLoader::new(assets);

    let mut rt = Runtime::new(options(), Some(Box::new(loader))).expect("runtime");
    let html = r#"<!doctype html>
        <script>
            window.events = [];
            window.addEventListener('load', () => window.events.push('win-load'));
        </script>
        <img id="good" src="/a.png" onload="window.events.push('good:' + this.naturalWidth + 'x' + this.naturalHeight + ':' + this.complete)">
        <img id="bad" src="http://doubleclick.net/pixel.gif" onerror="window.events.push('bad:' + this.naturalWidth + 'x' + this.naturalHeight + ':' + this.complete)">
        <template id="tpl"><img src="/never-fetched.png" onerror="window.events.push('tpl-bad')"></template>
        <div id="host"></div>
    "#;
    let mut doc = rt.parse_document(html);
    rt.finish_parsing(&mut doc);
    settle(&mut rt, &mut doc);

    assert_eq!(
        eval(&mut rt, &mut doc, "window.events.join('|')"),
        "good:32x16:true|bad:0x0:true|win-load"
    );
    // Inert `<template>` content must never trigger image fetches.
    assert!(
        !requests
            .lock()
            .expect("lock")
            .iter()
            .any(|u| u.contains("never-fetched")),
        "inert <template> <img> must not be fetched"
    );

    // Fragment insertion via `innerHTML` schedules load and fires `load`.
    eval(
        &mut rt,
        &mut doc,
        "window.dynLog = []; host.innerHTML = '<img id=\"frag\" src=\"/b.png\" onload=\"window.dynLog.push(this.naturalWidth + \\'x\\' + this.naturalHeight)\">';",
    );
    settle(&mut rt, &mut doc);
    assert_eq!(eval(&mut rt, &mut doc, "window.dynLog.join(',')"), "48x24");

    // Mutating `src` invalidates cached dimensions and reloads.
    eval(
        &mut rt,
        &mut doc,
        "window.swapLog = ''; good.onload = function () { window.swapLog = this.naturalWidth + 'x' + this.naturalHeight; }; good.src = '/b.png';",
    );
    settle(&mut rt, &mut doc);
    assert_eq!(eval(&mut rt, &mut doc, "window.swapLog"), "48x24");

    // Removing `src` clears natural dimensions cleanly without firing `error`.
    eval(
        &mut rt,
        &mut doc,
        "window.errAfterRemove = false; good.onerror = () => { window.errAfterRemove = true; }; good.removeAttribute('src');",
    );
    settle(&mut rt, &mut doc);
    assert_eq!(
        eval(
            &mut rt,
            &mut doc,
            "[good.naturalWidth, good.naturalHeight, good.complete, window.errAfterRemove].join(',')"
        ),
        "0,0,true,false"
    );
}

#[test]
fn set_image_dimensions_and_attached_runtime_work_cleanly() {
    let png = make_png(80, 40, [10, 20, 30, 255]);
    let mut assets = HashMap::new();
    assets.insert("http://127.0.0.1:8080/pic.png".into(), png);
    let (loader, requests) = BinaryMapLoader::new(assets);

    // 1. `Runtime::attach` on a scriptless document parsed independently.
    let mut doc = feather_html::parse_document(
        "<!doctype html><img id=\"logo\" src=\"/pic.png\"><img id=\"hint\" src=\"/remote.png\">",
    );
    let mut rt = Runtime::attach(
        options(),
        Some(Box::new(loader)),
        feather_runtime::FormState::new(),
    )
    .expect("attach");

    // Embedder supplies already-probed dimensions for `#hint` (zero network call!).
    let hint_node = doc.element_by_id("hint").expect("hint element");
    rt.set_image_dimensions(hint_node, 128, 96);

    assert_eq!(
        eval(
            &mut rt,
            &mut doc,
            "[hint.naturalWidth, hint.naturalHeight, hint.width, hint.height, hint.complete].join(',')"
        ),
        "128,96,128,96,true"
    );
    assert!(
        requests.lock().expect("lock").is_empty(),
        "set_image_dimensions must satisfy naturalWidth without re-fetching"
    );

    // `#logo` probes on demand through `ScriptLoader`.
    assert_eq!(
        eval(
            &mut rt,
            &mut doc,
            "[logo.naturalWidth, logo.naturalHeight, logo.width, logo.height, logo.complete].join(',')"
        ),
        "80,40,80,40,true"
    );

    // Changing `#hint`'s `src` invalidates the embedder-supplied dimensions.
    eval(&mut rt, &mut doc, "hint.src = '/pic.png';");
    settle(&mut rt, &mut doc);
    assert_eq!(
        eval(&mut rt, &mut doc, "[hint.naturalWidth, hint.naturalHeight].join(',')"),
        "80,40"
    );
}
