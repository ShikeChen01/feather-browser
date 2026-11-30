//! `<canvas>` from script: contexts, drawing read back through
//! `getImageData`, the lazily allocated bitmap, resizing, gradients,
//! patterns, paths, text, images and what the embedder paints.

use std::time::Duration;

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
    for _ in 0..20 {
        rt.run_until_idle(&mut doc, Duration::from_secs(2));
        rt.run_animation_frame(&mut doc);
        if !rt.has_pending_work() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    (rt, doc)
}

fn eval(rt: &mut Runtime, doc: &mut Document, src: &str) -> String {
    let e = rt.evaluate(doc, src);
    if let Some(x) = e.exception {
        return format!("threw {x}");
    }
    e.text
}

const PAGE: &str = "<canvas id=c width=100 height=50></canvas>";

#[test]
fn draws_and_reads_back() {
    let (mut rt, mut doc) = load(PAGE);
    assert_eq!(eval(&mut rt, &mut doc, "typeof c.getContext"), "function");
    assert_eq!(eval(&mut rt, &mut doc, "c.getContext('2d') === c.getContext('2d')"), "true");
    assert_eq!(eval(&mut rt, &mut doc, "c.getContext('webgl')"), "null");
    assert_eq!(eval(&mut rt, &mut doc, "c.getContext('2d') instanceof CanvasRenderingContext2D"), "true");
    assert_eq!(eval(&mut rt, &mut doc, "c.getContext('2d').canvas === c"), "true");
    let src = "var x = c.getContext('2d'); x.fillStyle = '#0f0'; x.fillRect(0, 0, 100, 50);
               Array.from(x.getImageData(50, 25, 1, 1).data).join()";
    assert_eq!(eval(&mut rt, &mut doc, src), "0,255,0,255");
    assert_eq!(eval(&mut rt, &mut doc, "x.fillStyle"), "#00ff00");
    assert_eq!(eval(&mut rt, &mut doc, "x.fillStyle = 'rgba(255,255,255,0.45)'; x.fillStyle"), "rgba(255, 255, 255, 0.45)");
    assert_eq!(eval(&mut rt, &mut doc, "x.fillStyle = 'bogus'; x.fillStyle"), "rgba(255, 255, 255, 0.45)");
    assert_eq!(eval(&mut rt, &mut doc, "x.lineWidth = -1; x.lineWidth"), "1");
    assert_eq!(eval(&mut rt, &mut doc, "x.globalCompositeOperation = 'xor'; x.globalCompositeOperation"), "xor");
    assert_eq!(eval(&mut rt, &mut doc, "x.save(); x.lineWidth = 5; x.restore(); x.lineWidth"), "1");
    // Errors as Web IDL and HTML say.
    assert_eq!(eval(&mut rt, &mut doc, "try { x.getImageData(0, 0, 0, 1) } catch (e) { e.name }"), "IndexSizeError");
    assert_eq!(eval(&mut rt, &mut doc, "try { x.arc(0, 0, -1, 0, 1) } catch (e) { e.name }"), "IndexSizeError");
    assert_eq!(eval(&mut rt, &mut doc, "try { x.fillRect(0, 0) } catch (e) { e.constructor.name }"), "TypeError");
    assert_eq!(eval(&mut rt, &mut doc, "try { new CanvasRenderingContext2D() } catch (e) { e.constructor.name }"), "TypeError");
    assert_eq!(eval(&mut rt, &mut doc, "try { CanvasRenderingContext2D.prototype.fillRect.call({}, 0, 0, 1, 1) } catch (e) { e.constructor.name }"), "TypeError");
}

#[test]
fn the_bitmap_is_made_on_the_first_drawing_and_reset_by_a_resize() {
    let (mut rt, mut doc) = load(PAGE);
    let canvas = doc.element_by_id("c").expect("canvas");
    eval(&mut rt, &mut doc, "var x = c.getContext('2d'); x.font = '20px serif'; x.measureText('hi').width > 0");
    assert_eq!(rt.stats().canvas_bytes, 0, "measuring allocates nothing");
    assert!(rt.canvas_frame(canvas).is_none());
    let before = rt.canvas_epoch();
    eval(&mut rt, &mut doc, "x.fillStyle = 'red'; x.fillRect(10, 10, 10, 10)");
    assert!(rt.canvas_epoch() > before);
    assert_eq!(rt.stats().canvas_bytes, 100 * 50 * 4);
    let frame = rt.canvas_frame(canvas).expect("pixels");
    assert_eq!((frame.width, frame.height), (100, 50));
    let at = (15 * 100 + 15) * 4;
    assert_eq!(&frame.rgba[at..at + 4], &[255, 0, 0, 255]);
    // Setting the width, even to the same value, clears it and frees the bitmap.
    assert_eq!(eval(&mut rt, &mut doc, "x.lineWidth = 3; c.width = c.width; x.lineWidth"), "1");
    assert_eq!(rt.stats().canvas_bytes, 0);
    assert_eq!(eval(&mut rt, &mut doc, "c.setAttribute('height', '20'); x.getImageData(0, 0, 200, 200).data.length"), String::from("160000"));
    assert_eq!(eval(&mut rt, &mut doc, "c.height"), "20");
    assert_eq!(eval(&mut rt, &mut doc, "c.width = -5; c.width"), "300");
}

#[test]
fn a_detached_canvas_frees_its_bitmap() {
    let (mut rt, mut doc) = load(PAGE);
    eval(&mut rt, &mut doc, "(function () { var d = document.createElement('canvas'); d.width = 400; d.height = 400; d.getContext('2d').fillRect(0, 0, 1, 1); })()");
    assert_eq!(rt.stats().canvas_bytes, 400 * 400 * 4);
    rt.collect_garbage(&mut doc);
    assert_eq!(rt.stats().canvas_bytes, 0);
    // Too large: a blank context and a warning, never a crash.
    assert_eq!(eval(&mut rt, &mut doc, "var big = document.createElement('canvas'); big.width = 100000; big.height = 100000; var b = big.getContext('2d'); b.fillRect(0, 0, 10, 10); b.getImageData(0, 0, 1, 1).data[3]"), "0");
    assert_eq!(rt.stats().canvas_bytes, 0);
}

#[test]
fn gradients_patterns_paths_and_text() {
    let (mut rt, mut doc) = load(PAGE);
    let src = "var x = c.getContext('2d');
        var g = x.createLinearGradient(0, 0, 100, 0);
        g.addColorStop(0, '#f00'); g.addColorStop(1, '#00f');
        x.fillStyle = g; x.fillRect(0, 0, 100, 50);
        var l = x.getImageData(1, 1, 1, 1).data, r = x.getImageData(98, 1, 1, 1).data;
        [x.fillStyle === g, l[0] > 200, r[2] > 200].join()";
    assert_eq!(eval(&mut rt, &mut doc, src), "true,true,true");
    // A stop added after the gradient was set is used (the gradient is live).
    let src = "var g2 = x.createLinearGradient(0, 0, 100, 0); x.fillStyle = g2; g2.addColorStop(0, '#0f0');
        x.fillRect(0, 0, 100, 50); x.getImageData(50, 25, 1, 1).data[1]";
    assert_eq!(eval(&mut rt, &mut doc, src), "255");
    assert_eq!(eval(&mut rt, &mut doc, "try { g.addColorStop(2, 'red') } catch (e) { e.name }"), "IndexSizeError");
    assert_eq!(eval(&mut rt, &mut doc, "try { g.addColorStop(0, 'nope') } catch (e) { e.name }"), "SyntaxError");
    let src = "var p = new Path2D('M 10 10 h 20 v 20 h -20 Z'); x.fillStyle = '#00f'; x.fill(p);
        [x.isPointInPath(p, 20, 20), x.isPointInPath(p, 50, 20), x.getImageData(20, 20, 1, 1).data[2]].join()";
    assert_eq!(eval(&mut rt, &mut doc, src), "true,false,255");
    let src = "var o = document.createElement('canvas'); o.width = 2; o.height = 2; var ox = o.getContext('2d');
        ox.fillStyle = '#f0f'; ox.fillRect(0, 0, 1, 1);
        x.clearRect(0, 0, 100, 50); x.fillStyle = x.createPattern(o, 'repeat'); x.fillRect(0, 0, 100, 50);
        Array.from(x.getImageData(2, 2, 1, 1).data).join() + '/' + x.getImageData(3, 3, 1, 1).data[3]";
    assert_eq!(eval(&mut rt, &mut doc, src), "255,0,255,255/0");
    assert_eq!(eval(&mut rt, &mut doc, "try { x.createPattern(o, 'bad') } catch (e) { e.name }"), "SyntaxError");
    let src = "x.clearRect(0, 0, 100, 50); x.drawImage(o, 0, 0, 2, 2, 0, 0, 100, 50); x.getImageData(10, 10, 1, 1).data[0]";
    assert_eq!(eval(&mut rt, &mut doc, src), "255");
    let src = "x.font = 'bold 20px sans-serif'; x.font";
    assert_eq!(eval(&mut rt, &mut doc, src), "bold 20px sans-serif");
    let src = "x.clearRect(0, 0, 100, 50); x.fillStyle = '#000'; x.fillText('Hello', 5, 30);
        var d = x.getImageData(0, 0, 100, 50).data, n = 0; for (var i = 3; i < d.length; i += 4) if (d[i]) n++; n > 20";
    assert_eq!(eval(&mut rt, &mut doc, src), "true");
    let src = "var m = x.measureText('Hello'); [m instanceof TextMetrics, m.width > 10].join()";
    assert_eq!(eval(&mut rt, &mut doc, src), "true,true");
    let src = "x.setTransform(2, 0, 0, 2, 5, 6); var t = x.getTransform(); [t.a, t.e, t.f, t.is2D].join()";
    assert_eq!(eval(&mut rt, &mut doc, src), "2,5,6,true");
}

#[test]
fn image_data_data_urls_bitmaps_and_offscreen_canvases() {
    let (mut rt, mut doc) = load(PAGE);
    let src = "var x = c.getContext('2d'); var d = new ImageData(2, 2); d.data[0] = 255; d.data[3] = 255;
        x.putImageData(d, 1, 1); Array.from(x.getImageData(1, 1, 1, 1).data).join()";
    assert_eq!(eval(&mut rt, &mut doc, src), "255,0,0,255");
    assert_eq!(eval(&mut rt, &mut doc, "try { new ImageData(0, 1) } catch (e) { e.name }"), "IndexSizeError");
    assert_eq!(eval(&mut rt, &mut doc, "new ImageData(new Uint8ClampedArray(16), 2).height"), "2");
    assert_eq!(eval(&mut rt, &mut doc, "c.toDataURL().slice(0, 22)"), "data:image/png;base64,");
    let blank = "var e = document.createElement('canvas'); e.width = 0; e.toDataURL()";
    assert_eq!(eval(&mut rt, &mut doc, blank), "data:,");
    let src = "var oc = new OffscreenCanvas(10, 10); var ox = oc.getContext('2d'); ox.fillStyle = 'lime'; ox.fillRect(0, 0, 10, 10);
        x.drawImage(oc, 50, 0); [ox instanceof OffscreenCanvasRenderingContext2D, x.getImageData(55, 5, 1, 1).data[1]].join()";
    assert_eq!(eval(&mut rt, &mut doc, src), "true,255");
    let src = "var bm = oc.transferToImageBitmap(); [bm.width, bm.height, ox.getImageData(1, 1, 1, 1).data[3]].join()";
    assert_eq!(eval(&mut rt, &mut doc, src), "10,10,0");
    let src = "var out = ''; createImageBitmap(d).then(function (b) { out = b.width + 'x' + b.height; }); 0";
    eval(&mut rt, &mut doc, src);
    rt.run_until_idle(&mut doc, Duration::from_millis(100));
    assert_eq!(eval(&mut rt, &mut doc, "out"), "2x2");
}

#[test]
fn images_from_data_urls_draw_and_fire_load() {
    // A 1x1 red PNG.
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==";
    let page = format!("{PAGE}<img id=i src='data:image/png;base64,{png}'>");
    let (mut rt, mut doc) = load(&page);
    assert_eq!(eval(&mut rt, &mut doc, "i.naturalWidth"), "1");
    let src = "var x = c.getContext('2d'); x.drawImage(i, 0, 0, 100, 50); Array.from(x.getImageData(50, 25, 1, 1).data).join()";
    assert_eq!(eval(&mut rt, &mut doc, src), "255,0,0,255");
    let src = format!("var got = ''; var j = new Image(); j.onload = function () {{ got = 'load ' + j.complete; }}; j.src = 'data:image/png;base64,{png}'; got");
    assert_eq!(eval(&mut rt, &mut doc, &src), "");
    rt.run_until_idle(&mut doc, Duration::from_millis(100));
    assert_eq!(eval(&mut rt, &mut doc, "got"), "load true");
    let src = "var bad = ''; var k = new Image(); k.onerror = function () { bad = 'error'; }; k.src = 'data:image/png;base64,AAAA'; 0";
    eval(&mut rt, &mut doc, src);
    rt.run_until_idle(&mut doc, Duration::from_millis(100));
    assert_eq!(eval(&mut rt, &mut doc, "bad"), "error");
    assert_eq!(eval(&mut rt, &mut doc, "try { x.drawImage(k, 0, 0) } catch (e) { e.name }"), "InvalidStateError");
}
