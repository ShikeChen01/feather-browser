//! End-to-end tests: pages parsed with scripting, their scripts run, the
//! event loop driven, and the results read back through script.

use std::collections::HashMap;
use std::time::Duration;

use feather_dom::Document;
use feather_runtime::{ConsoleLevel, KeyInput, KeyModifiers, PointerInput, Runtime, RuntimeOptions, ScriptLoader};

struct MapLoader(HashMap<String, String>);

impl ScriptLoader for MapLoader {
    fn fetch(&mut self, url: &str) -> Result<String, String> {
        self.0.get(url).cloned().ok_or_else(|| format!("404 {url}"))
    }
}

fn options() -> RuntimeOptions {
    RuntimeOptions {
        url: "http://test.local/dir/page.html".into(),
        task_time: Duration::from_millis(500),
        ..RuntimeOptions::default()
    }
}

fn load_with(html: &str, scripts: &[(&str, &str)]) -> (Runtime, Document) {
    let map = scripts.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let mut rt = Runtime::new(options(), Some(Box::new(MapLoader(map)))).expect("runtime");
    let mut doc = rt.parse_document(html);
    rt.finish_parsing(&mut doc);
    settle(&mut rt, &mut doc);
    (rt, doc)
}

fn load(html: &str) -> (Runtime, Document) {
    load_with(html, &[])
}

fn settle(rt: &mut Runtime, doc: &mut Document) {
    for _ in 0..200 {
        rt.run_until_idle(doc, Duration::from_secs(2));
        rt.run_animation_frame(doc);
        match rt.next_wakeup_ms() {
            Some(ms) if ms <= 50 => std::thread::sleep(Duration::from_millis(ms)),
            _ if rt.wants_animation_frame() => {}
            _ => break,
        }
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
fn inline_script_changes_the_dom() {
    let (mut rt, mut doc) = load("<p id=x>hi</p><script>document.getElementById('x').textContent = 'bye'</script>");
    assert_eq!(eval(&mut rt, &mut doc, "document.getElementById('x').textContent"), "bye");
    assert_eq!(eval(&mut rt, &mut doc, "document.body.innerHTML"), "<p id=\"x\">bye</p><script>document.getElementById('x').textContent = 'bye'</script>");
}

#[test]
fn scripts_see_only_what_is_parsed() {
    let (mut rt, mut doc) = load("<p>a</p><script>window.n = document.getElementsByTagName('p').length</script><p>b</p>");
    assert_eq!(eval(&mut rt, &mut doc, "n"), "1");
    assert_eq!(eval(&mut rt, &mut doc, "document.getElementsByTagName('p').length"), "2");
}

#[test]
fn document_write_inserts_at_the_script() {
    let (mut rt, mut doc) = load("<div id=a><script>document.write('<b id=w>written</b>')</script><i>after</i></div>");
    assert_eq!(eval(&mut rt, &mut doc, "a.innerHTML.replace(/<script>.*<\\/script>/, '')"), "<b id=\"w\">written</b><i>after</i>");
}

#[test]
fn document_write_of_a_script_runs_it() {
    let (mut rt, mut doc) = load("<script>document.write('<script>window.x = 1<\\/script>'); window.y = window.x</script><script>window.z = window.x</script>");
    assert_eq!(eval(&mut rt, &mut doc, "[x, y, z].join()"), "1,,1");
}

#[test]
fn script_order() {
    let scripts = [
        ("http://test.local/dir/defer.js", "log.push('defer')"),
        ("http://test.local/dir/async.js", "log.push('async')"),
        ("http://test.local/dir/block.js", "log.push('block:' + document.currentScript.id)"),
    ];
    let html = "<script>window.log = []; document.addEventListener('DOMContentLoaded', () => log.push('dcl')); window.onload = () => log.push('load');</script>\
        <script src=defer.js defer></script><script src=async.js async></script>\
        <script src=block.js id=b></script><script>log.push('inline')</script>";
    let (mut rt, mut doc) = load_with(html, &scripts);
    assert_eq!(eval(&mut rt, &mut doc, "log.join()"), "block:b,inline,defer,dcl,async,load");
    assert!(rt.load_fired());
    assert_eq!(eval(&mut rt, &mut doc, "document.readyState"), "complete");
}

#[test]
fn missing_script_fires_error() {
    let html = "<script>window.log = []</script><script src=missing.js onerror=\"log.push('error')\"></script>";
    let (mut rt, mut doc) = load(html);
    assert_eq!(eval(&mut rt, &mut doc, "log.join()"), "error");
}

#[test]
fn dynamic_scripts_run() {
    let html = "<script>window.log = []; var s = document.createElement('script'); s.textContent = 'log.push(1)'; document.head.appendChild(s); log.push(2)</script>";
    let (mut rt, mut doc) = load(html);
    assert_eq!(eval(&mut rt, &mut doc, "log.join()"), "1,2");
}

#[test]
fn timers_microtasks_and_frames() {
    let html = "<script>window.log = [];\
        setTimeout(() => log.push('t2'), 20); setTimeout(() => log.push('t1'), 0);\
        Promise.resolve().then(() => log.push('p')); queueMicrotask(() => log.push('m'));\
        requestAnimationFrame(t => log.push('raf:' + (typeof t)));\
        var n = 0, id = setInterval(() => { if (++n == 3) { clearInterval(id); log.push('i3') } }, 1);\
        log.push('sync')</script>";
    let (mut rt, mut doc) = load(html);
    let log = eval(&mut rt, &mut doc, "log.join()");
    assert!(log.starts_with("sync,p,m"), "{log}");
    for part in ["t1", "t2", "i3", "raf:number"] {
        assert!(log.contains(part), "{log}");
    }
    assert!(log.find("t1").unwrap() < log.find("t2").unwrap(), "{log}");
}

#[test]
fn errors_go_to_the_console_and_onerror() {
    let html = "<script>window.seen = []; window.onerror = (msg, src, line, col, e) => { seen.push(msg); };</script>\
        <script>throw new TypeError('boom')</script><script>window.after = 1</script>";
    let (mut rt, mut doc) = load(html);
    assert_eq!(eval(&mut rt, &mut doc, "seen.join()"), "Uncaught TypeError: boom");
    assert_eq!(eval(&mut rt, &mut doc, "after"), "1");
    let (mut rt2, mut doc2) = load("<script>null.x</script><script>window.ok = 1</script>");
    assert_eq!(eval(&mut rt2, &mut doc2, "ok"), "1");
    let console = rt2.take_console();
    assert!(console.iter().any(|m| m.level == ConsoleLevel::Error && m.text.contains("TypeError")), "{console:?}");
}

#[test]
fn an_endless_loop_is_stopped() {
    let html = "<script>while (true) {}</script><script>window.ok = 1</script>";
    let started = std::time::Instant::now();
    let (mut rt, mut doc) = load(html);
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(eval(&mut rt, &mut doc, "ok"), "1");
    assert!(!rt.errors().is_empty());
    let e = rt.evaluate(&mut doc, "for (;;) {}");
    assert!(e.exception.is_some());
    // A timer that loops is stopped too, and the page goes on.
    eval(&mut rt, &mut doc, "setTimeout(() => { for (;;) {} }, 0); setTimeout(() => { window.later = 2 }, 0)");
    settle(&mut rt, &mut doc);
    assert_eq!(eval(&mut rt, &mut doc, "later"), "2");
}

#[test]
fn deep_recursion_is_a_range_error() {
    let (mut rt, mut doc) = load("<script>function f() { return f() } try { f() } catch (e) { window.r = e.name }</script>");
    assert_eq!(eval(&mut rt, &mut doc, "r"), "RangeError");
}

#[test]
fn wrappers_are_unique_and_survive_collection() {
    let (mut rt, mut doc) = load("<div id=a><span></span></div>");
    assert_eq!(eval(&mut rt, &mut doc, "document.body.firstChild === document.getElementById('a')"), "true");
    eval(&mut rt, &mut doc, "a.expando = 42; window.detached = document.createElement('p'); detached.appendChild(document.createElement('i')).tag = 7");
    rt.collect_garbage(&mut doc);
    assert_eq!(eval(&mut rt, &mut doc, "document.getElementById('a').expando"), "42");
    assert_eq!(eval(&mut rt, &mut doc, "detached.firstChild.tag"), "7");
    let before = rt.stats().wrappers;
    eval(&mut rt, &mut doc, "for (let i = 0; i < 1000; i++) document.createElement('div'); 0");
    rt.collect_garbage(&mut doc);
    assert!(rt.stats().wrappers <= before + 5, "{} -> {}", before, rt.stats().wrappers);
}

#[test]
fn inner_html_and_outer_html() {
    let (mut rt, mut doc) = load("<div id=a></div>");
    eval(&mut rt, &mut doc, "a.innerHTML = '<p class=x>one</p><p>two</p>'");
    assert_eq!(eval(&mut rt, &mut doc, "a.children.length + ':' + a.firstChild.className"), "2:x");
    eval(&mut rt, &mut doc, "a.firstChild.outerHTML = '<b>b</b>'");
    assert_eq!(eval(&mut rt, &mut doc, "a.innerHTML"), "<b>b</b><p>two</p>");
    assert_eq!(eval(&mut rt, &mut doc, "a.outerHTML"), "<div id=\"a\"><b>b</b><p>two</p></div>");
}

#[test]
fn events_capture_bubble_and_cancel() {
    let (mut rt, mut doc) = load("<div id=o><span id=i></span></div>");
    let r = eval(
        &mut rt,
        &mut doc,
        "var log = []; \
         o.addEventListener('x', e => log.push('o-capture:' + e.eventPhase), true); \
         o.addEventListener('x', e => log.push('o-bubble:' + e.eventPhase)); \
         i.addEventListener('x', e => { log.push('i:' + e.eventPhase); e.preventDefault() }); \
         window.addEventListener('x', e => log.push('window')); \
         var ev = new CustomEvent('x', {bubbles: true, cancelable: true, detail: 5}); \
         var r = i.dispatchEvent(ev); log.push(r, ev.defaultPrevented, ev.detail, ev.target === i); log.join()",
    );
    assert_eq!(r, "o-capture:1,i:2,o-bubble:3,window,false,true,5,true");
}

#[test]
fn handler_attributes() {
    let (mut rt, mut doc) = load("<button id=b onclick=\"window.clicked = (window.clicked || 0) + 1\">x</button>");
    eval(&mut rt, &mut doc, "b.click(); b.click()");
    assert_eq!(eval(&mut rt, &mut doc, "clicked"), "2");
    eval(&mut rt, &mut doc, "b.onclick = () => { window.clicked = 'prop' }; b.click()");
    assert_eq!(eval(&mut rt, &mut doc, "clicked"), "prop");
    eval(&mut rt, &mut doc, "b.setAttribute('onclick', 'window.clicked = \"attr\"'); b.click()");
    assert_eq!(eval(&mut rt, &mut doc, "clicked"), "attr");
}

#[test]
fn mutation_observer() {
    let (mut rt, mut doc) = load(
        "<div id=a></div><script>window.records = []; new MutationObserver(rs => { for (const r of rs) records.push(r.type + ':' + (r.attributeName || r.addedNodes.length)) })\
         .observe(a, {childList: true, attributes: true, subtree: true}); a.appendChild(document.createElement('p')); a.title = 't';</script>",
    );
    assert_eq!(eval(&mut rt, &mut doc, "records.join()"), "childList:1,attributes:title");
}

#[test]
fn collections_are_live() {
    let (mut rt, mut doc) = load("<ul id=u><li>1<li>2</ul>");
    let r = eval(
        &mut rt,
        &mut doc,
        "var c = u.children, k = u.childNodes, g = document.getElementsByTagName('li'); \
         u.appendChild(document.createElement('li')); \
         [c.length, k.length, g.length, c === u.children, c[0].textContent, c.item(1).textContent, Array.from(g).length, [...k].length].join()",
    );
    assert_eq!(r, "3,3,3,true,1,2,3,3");
    let r = eval(&mut rt, &mut doc, "var l = u.firstChild.classList; l.add('a', 'b'); l.toggle('a'); [l.length, l.value, u.firstChild.className, l.contains('b')].join()");
    assert_eq!(r, "1,b,b,true");
}

#[test]
fn style_declaration() {
    let (mut rt, mut doc) = load("<div id=a style='color: red'></div>");
    let r = eval(
        &mut rt,
        &mut doc,
        "a.style.backgroundColor = 'blue'; a.style.setProperty('margin-top', '3px'); \
         [a.style.color, a.style.getPropertyValue('background-color'), a.style.marginTop, a.getAttribute('style')].join('|')",
    );
    assert_eq!(r, "red|blue|3px|color: red; background-color: blue; margin-top: 3px;");
}

#[test]
fn url_params_abort_and_storage() {
    let (mut rt, mut doc) = load("");
    let r = eval(
        &mut rt,
        &mut doc,
        "var u = new URL('../x?a=1&b=2#h', location.href); u.searchParams.append('c', '3'); \
         [u.href, u.searchParams.get('b'), new URLSearchParams({q: 'a b'}).toString()].join(' ')",
    );
    assert_eq!(r, "http://test.local/x?a=1&b=2&c=3#h 2 q=a+b");
    let r = eval(
        &mut rt,
        &mut doc,
        "var c = new AbortController(), seen = 0; c.signal.addEventListener('abort', () => seen++); c.abort(); \
         [c.signal.aborted, seen, c.signal.reason.name, c.signal.reason instanceof DOMException].join()",
    );
    assert_eq!(r, "true,1,AbortError,true");
    let r = eval(&mut rt, &mut doc, "localStorage.setItem('k', 1); localStorage.k2 = 'v'; [localStorage.getItem('k'), localStorage.length, sessionStorage.length].join()");
    assert_eq!(r, "1,2,0");
}

#[test]
fn window_basics() {
    let (mut rt, mut doc) = load("<title>T</title>");
    let r = eval(
        &mut rt,
        &mut doc,
        "[window === globalThis, self === window, document.title, location.pathname, typeof navigator.userAgent, btoa('hi'), atob('aGk=')].join()",
    );
    assert_eq!(r, "true,true,T,/dir/page.html,string,aGk=,hi");
    eval(&mut rt, &mut doc, "console.log('hello', 1, {a: 2})");
    let console = rt.take_console();
    assert!(console.iter().any(|m| m.text == "hello 1 {a: 2}"), "{console:?}");
}

#[test]
fn dom_exceptions() {
    let (mut rt, mut doc) = load("<div id=a></div>");
    let r = eval(&mut rt, &mut doc, "try { a.appendChild(document) } catch (e) { [e.name, e.code, e instanceof DOMException].join() }");
    assert_eq!(r, "HierarchyRequestError,3,true");
    let r = eval(&mut rt, &mut doc, "try { document.createElement('1') } catch (e) { e.name }");
    assert_eq!(r, "InvalidCharacterError");
}

#[test]
fn interface_objects() {
    let (mut rt, mut doc) = load("<a href=x>a</a>");
    let r = eval(
        &mut rt,
        &mut doc,
        "var a = document.querySelector('a'); [a instanceof HTMLAnchorElement, a instanceof Element, a instanceof Node, a instanceof EventTarget, \
         Object.prototype.toString.call(a), a.href, typeof Node.ELEMENT_NODE, document instanceof Document].join()",
    );
    assert_eq!(r, "true,true,true,true,[object HTMLAnchorElement],http://test.local/dir/x,number,true");
    assert_eq!(eval(&mut rt, &mut doc, "try { new Node() } catch (e) { e.name }"), "TypeError");
}

#[test]
fn hostile_pages_do_not_crash() {
    let pages = [
        "<script>var d = document.body; for (var i = 0; i < 100000; i++) d = d.appendChild(document.createElement('div'));</script>",
        "<script>document.write('<script>document.write(\"x\")<\\/script>'.repeat(1000))</script>",
        "<script>var a = document.createElement('div'); a.appendChild(a)</script>",
        "<script>Object.defineProperty(Node.prototype, 'appendChild', {get() { throw 1 }}); document.body.innerHTML = '<p>'</script>",
        "<script>setInterval(() => {}, 0)</script>",
        "<script>(function f() { requestAnimationFrame(f) })()</script>",
        "<script>for (var i = 0; i < 1e6; i++) setTimeout(() => {}, 1e9)</script>",
        "<script>document.documentElement.remove(); document.write('x')</script>",
        "<script>window.onerror = () => { throw 2 }; throw 1</script>",
        "<script>new MutationObserver(() => document.body.appendChild(document.createElement('i'))).observe(document.body, {childList: true}); document.body.appendChild(document.createElement('i'))</script>",
    ];
    for page in pages {
        let mut rt = Runtime::new(options(), None).expect("runtime");
        let mut doc = rt.parse_document(page);
        rt.finish_parsing(&mut doc);
        for _ in 0..5 {
            rt.run_until_idle(&mut doc, Duration::from_millis(300));
            rt.run_animation_frame(&mut doc);
        }
        assert!(rt.evaluate(&mut doc, "1 + 1").number == Some(2.0), "{page}");
    }
}

#[test]
fn bytes_per_wrapper() {
    const N: usize = 20_000;
    let html = format!("<body>{}</body>", "<i></i>".repeat(N));
    let mut rt = Runtime::new(options(), None).expect("runtime");
    let mut doc = rt.parse_document(&html);
    rt.finish_parsing(&mut doc);
    rt.run_until_idle(&mut doc, Duration::from_secs(2));
    // The body's wrapper and the loop's code exist before the count.
    eval(&mut rt, &mut doc, "var walk = () => { let n = document.body.firstChild, k = 0; while (n) { k++; n = n.nextSibling } return k }; document.body; 0");
    rt.collect_garbage(&mut doc);
    let (heap0, wrappers0, table0) = (rt.stats().heap_bytes, rt.stats().wrappers, rt.wrapper_table_bytes());
    assert_eq!(eval(&mut rt, &mut doc, "walk()"), N.to_string());
    rt.collect_garbage(&mut doc);
    let (heap1, wrappers1, table1) = (rt.stats().heap_bytes, rt.stats().wrappers, rt.wrapper_table_bytes());
    let made = wrappers1 - wrappers0;
    assert!(made >= N, "{made}");
    let heap = (heap1 - heap0) as f64 / made as f64;
    let table = table1.saturating_sub(table0) as f64 / made as f64;
    println!("bytes per wrapper: {heap:.1} in the JS heap + {table:.1} in the wrapper table ({made} wrappers)");
    assert!(heap + table < 256.0, "{heap} + {table}");
}

// ----- user input: event order and default actions -----

fn at(doc: &Document, id: &str, x: f64, y: f64) -> PointerInput {
    PointerInput {
        target: doc.element_by_id(id),
        client_x: x,
        client_y: y,
        screen_x: x,
        screen_y: y,
        ..PointerInput::default()
    }
}

fn click_at(rt: &mut Runtime, doc: &mut Document, id: &str) {
    let p = at(doc, id, 5.0, 5.0);
    rt.pointer_move(doc, &p);
    rt.pointer_down(doc, &p);
    rt.pointer_up(doc, &p);
}

const LOGGER: &str = "<script>window.log = []; function watch(el, types) { for (const t of types) el.addEventListener(t, e => log.push(e.type + '@' + (e.currentTarget.id || e.currentTarget.nodeName))); }</script>";

#[test]
fn a_click_fires_pointer_and_mouse_events_in_order() {
    let (mut rt, mut doc) = load(&format!(
        "{LOGGER}<div id=outer><button id=b>go</button></div><script>watch(b, ['pointerover','pointerenter','mouseover','mouseenter','pointermove','mousemove','pointerdown','mousedown','focus','pointerup','mouseup','click']); watch(outer, ['mouseenter'])</script>"
    ));
    click_at(&mut rt, &mut doc, "b");
    assert_eq!(
        eval(&mut rt, &mut doc, "log.join(' ')"),
        "pointerover@b pointerenter@b mouseover@b mouseenter@outer mouseenter@b pointermove@b mousemove@b pointerdown@b mousedown@b focus@b pointerup@b mouseup@b click@b"
    );
    assert_eq!(eval(&mut rt, &mut doc, "document.activeElement.id"), "b");
}

#[test]
fn mouse_events_carry_coordinates_buttons_and_modifiers() {
    let (mut rt, mut doc) = load(
        "<div id=t>x</div><script>t.addEventListener('mousedown', e => window.d = [e.isTrusted, e.clientX, e.clientY, e.pageX, e.button, e.buttons, e.shiftKey, e.detail, e instanceof MouseEvent].join())</script>",
    );
    let mut p = at(&doc, "t", 12.0, 34.0);
    p.modifiers = KeyModifiers {
        shift: true,
        ..KeyModifiers::default()
    };
    rt.pointer_down(&mut doc, &p);
    assert_eq!(eval(&mut rt, &mut doc, "d"), "true,12,34,12,0,1,true,1,true");
}

#[test]
fn moving_between_elements_fires_boundary_events_with_related_targets() {
    let (mut rt, mut doc) = load(
        "<div id=a>a</div><div id=b>b</div><script>window.log = []; for (const el of [a, b]) for (const t of ['mouseover','mouseout','mouseenter','mouseleave']) el.addEventListener(t, e => log.push(e.type + '@' + el.id + '<' + (e.relatedTarget ? e.relatedTarget.id : 'null')))</script>",
    );
    let pa = at(&doc, "a", 1.0, 1.0);
    let pb = at(&doc, "b", 1.0, 30.0);
    rt.pointer_move(&mut doc, &pa);
    rt.pointer_move(&mut doc, &pb);
    assert_eq!(
        eval(&mut rt, &mut doc, "log.join(' ')"),
        "mouseover@a<null mouseenter@a<null mouseout@a<b mouseleave@a<b mouseover@b<a mouseenter@b<a"
    );
}

#[test]
fn a_canceled_click_undoes_the_checkbox() {
    let (mut rt, mut doc) = load(
        "<input type=checkbox id=c><script>window.n = 0; c.addEventListener('change', () => n++); c.addEventListener('click', e => { window.during = c.checked; e.preventDefault(); })</script>",
    );
    click_at(&mut rt, &mut doc, "c");
    // Legacy pre-activation: checked while the click is dispatched, then
    // restored because it was canceled; no change event.
    assert_eq!(eval(&mut rt, &mut doc, "[during, c.checked, n].join()"), "true,false,0");
    let (mut rt, mut doc) = load(
        "<input type=checkbox id=c><script>window.log = []; c.addEventListener('input', () => log.push('input')); c.addEventListener('change', () => log.push('change'))</script>",
    );
    click_at(&mut rt, &mut doc, "c");
    assert_eq!(eval(&mut rt, &mut doc, "c.checked + ' ' + log.join()"), "true input,change");
}

#[test]
fn a_canceled_link_click_does_not_navigate() {
    let (mut rt, mut doc) = load("<a id=l href=next.html>next</a><script>l.addEventListener('click', e => e.preventDefault())</script>");
    click_at(&mut rt, &mut doc, "l");
    assert_eq!(rt.take_navigation_request(), None);
    let (mut rt, mut doc) = load("<a id=l href=next.html>next</a>");
    click_at(&mut rt, &mut doc, "l");
    assert_eq!(rt.take_navigation_request().as_deref(), Some("http://test.local/dir/next.html"));
}

#[test]
fn a_canceled_mousedown_keeps_focus_where_it_was() {
    let (mut rt, mut doc) = load("<input id=a><input id=b><script>a.focus(); b.addEventListener('mousedown', e => e.preventDefault())</script>");
    click_at(&mut rt, &mut doc, "b");
    assert_eq!(eval(&mut rt, &mut doc, "document.activeElement.id"), "a");
}

#[test]
fn focus_moves_with_blur_focusout_focus_focusin() {
    let (mut rt, mut doc) = load(
        "<input id=a><input id=b><script>window.log = []; for (const el of [a, b]) for (const t of ['focus','blur','focusin','focusout']) el.addEventListener(t, e => log.push(e.type + '@' + el.id + '<' + (e.relatedTarget ? e.relatedTarget.id : 'null')))</script>",
    );
    click_at(&mut rt, &mut doc, "a");
    eval(&mut rt, &mut doc, "log = []");
    click_at(&mut rt, &mut doc, "b");
    assert_eq!(eval(&mut rt, &mut doc, "log.join(' ')"), "blur@a<b focusout@a<b focus@b<a focusin@b<a");
}

fn key(name: &str, code: &str, vk: u32) -> KeyInput {
    KeyInput {
        key: name.into(),
        code: code.into(),
        key_code: vk,
        ..KeyInput::default()
    }
}

#[test]
fn typing_fires_key_and_input_events_and_edits_the_value() {
    let (mut rt, mut doc) = load(&format!(
        "{LOGGER}<input id=t><script>t.focus(); watch(t, ['keydown','keypress','beforeinput','input','keyup']); t.addEventListener('keydown', e => log.push(e.key + '/' + e.code + '/' + e.keyCode))</script>"
    ));
    rt.key_down(&mut doc, &key("a", "KeyA", 0x41));
    rt.text_input(&mut doc, "a", KeyModifiers::default());
    rt.key_up(&mut doc, &key("a", "KeyA", 0x41));
    assert_eq!(
        eval(&mut rt, &mut doc, "log.join(' ') + ' ' + t.value"),
        "keydown@t a/KeyA/65 keypress@t beforeinput@t input@t keyup@t a"
    );
}

#[test]
fn a_canceled_keydown_types_nothing() {
    let (mut rt, mut doc) = load("<input id=t><script>t.focus(); t.addEventListener('keydown', e => e.preventDefault())</script>");
    let outcome = rt.key_down(&mut doc, &key("a", "KeyA", 0x41));
    assert!(outcome.prevented);
    rt.text_input(&mut doc, "a", KeyModifiers::default());
    assert_eq!(eval(&mut rt, &mut doc, "t.value"), "");
    let (mut rt, mut doc) = load("<input id=t><script>t.focus(); t.addEventListener('beforeinput', e => e.preventDefault())</script>");
    rt.key_down(&mut doc, &key("a", "KeyA", 0x41));
    rt.text_input(&mut doc, "a", KeyModifiers::default());
    assert_eq!(eval(&mut rt, &mut doc, "t.value"), "");
}

#[test]
fn keys_without_focus_go_to_the_body() {
    let (mut rt, mut doc) = load("<body><script>document.body.addEventListener('keydown', e => window.k = e.target.nodeName + ' ' + e.key)</script>");
    rt.key_down(&mut doc, &key("Escape", "Escape", 0x1B));
    assert_eq!(eval(&mut rt, &mut doc, "k"), "BODY Escape");
}

#[test]
fn enter_submits_and_a_canceled_submit_sends_nothing() {
    let page = "<form id=f action=go><input id=q name=q value=x><button id=s>send</button></form>";
    let (mut rt, mut doc) = load(page);
    eval(&mut rt, &mut doc, "q.focus()");
    rt.key_down(&mut doc, &key("Enter", "Enter", 0x0D));
    let sent = rt.take_submission().expect("submitted");
    assert_eq!(sent.url.href(), "http://test.local/dir/go?q=x");
    let (mut rt, mut doc) = load(&format!(
        "{page}<script>f.addEventListener('submit', e => {{ window.by = e.submitter.id; e.preventDefault() }})</script>"
    ));
    click_at(&mut rt, &mut doc, "s");
    assert!(rt.take_submission().is_none());
    assert_eq!(eval(&mut rt, &mut doc, "by"), "s");
}

#[test]
fn script_values_and_user_typing_share_one_form_state() {
    let (mut rt, mut doc) = load("<input id=t><script>t.value = 'ab'; t.focus()</script>");
    let t = doc.element_by_id("t").expect("t");
    // Layout paints from this state.
    assert_eq!(rt.forms().value(&doc, t), "ab");
    assert_eq!(rt.focused(), Some(t));
    rt.text_input(&mut doc, "c", KeyModifiers::default());
    assert_eq!(eval(&mut rt, &mut doc, "t.value"), "abc");
    // Typing marks it for `change`, fired when focus leaves.
    eval(&mut rt, &mut doc, "t.onchange = () => window.changed = t.value; t.blur()");
    assert_eq!(eval(&mut rt, &mut doc, "changed"), "abc");
}

#[test]
fn passive_wheel_listeners_cannot_cancel_scrolling() {
    let (mut rt, mut doc) = load("<div id=t>x</div><script>window.addEventListener('wheel', e => { e.preventDefault(); window.seen = e.deltaY })</script>");
    let p = at(&doc, "t", 1.0, 1.0);
    // A wheel listener on the window is passive by default.
    assert!(!rt.wheel(&mut doc, &p, (0.0, 40.0), 0).prevented);
    assert_eq!(eval(&mut rt, &mut doc, "seen"), "40");
    let (mut rt, mut doc) = load("<div id=t>x</div><script>window.addEventListener('wheel', e => e.preventDefault(), { passive: false })</script>");
    let p = at(&doc, "t", 1.0, 1.0);
    assert!(rt.wheel(&mut doc, &p, (0.0, 40.0), 0).prevented);
}

#[test]
fn secondary_and_middle_buttons_fire_auxclick_and_contextmenu() {
    let (mut rt, mut doc) = load(&format!(
        "{LOGGER}<div id=t>x</div><script>watch(t, ['mousedown','mouseup','click','auxclick','contextmenu'])</script>"
    ));
    let mut p = at(&doc, "t", 1.0, 1.0);
    p.button = 2;
    rt.pointer_down(&mut doc, &p);
    rt.pointer_up(&mut doc, &p);
    p.button = 1;
    rt.pointer_down(&mut doc, &p);
    rt.pointer_up(&mut doc, &p);
    assert_eq!(
        eval(&mut rt, &mut doc, "log.join(' ')"),
        "mousedown@t mouseup@t auxclick@t contextmenu@t mousedown@t mouseup@t auxclick@t"
    );
}

#[test]
fn two_quick_clicks_make_a_dblclick() {
    let (mut rt, mut doc) = load("<div id=t>x</div><script>window.log = []; for (const ty of ['click', 'dblclick']) t.addEventListener(ty, e => log.push(ty + e.detail))</script>");
    click_at(&mut rt, &mut doc, "t");
    click_at(&mut rt, &mut doc, "t");
    assert_eq!(eval(&mut rt, &mut doc, "log.join(' ')"), "click1 click2 dblclick2");
}

#[test]
fn scrolling_fires_scroll_at_the_document() {
    let (mut rt, mut doc) = load("<script>window.n = 0; window.addEventListener('scroll', () => { n++; window.y = scrollY })</script>");
    rt.scrolled(None, (0.0, 120.0));
    settle(&mut rt, &mut doc);
    assert_eq!(eval(&mut rt, &mut doc, "n + ' ' + y"), "1 120");
}

#[test]
fn documents_can_be_made_parsed_and_serialized() {
    let (mut rt, mut doc) = load("<p>x</p>");
    assert_eq!(
        eval(&mut rt, &mut doc, "const d = document.implementation.createHTMLDocument('t'); d.body.innerHTML = '<b>1</b>'; d.title + d.body.firstChild.ownerDocument.title + (d.body.ownerDocument === d)"),
        "tttrue"
    );
    assert_eq!(
        eval(&mut rt, &mut doc, "const x = new DOMParser().parseFromString('<r xmlns=\"urn:a\"><c/></r>', 'application/xml'); new XMLSerializer().serializeToString(x)"),
        "<r xmlns=\"urn:a\"><c/></r>"
    );
    assert_eq!(
        eval(&mut rt, &mut doc, "const n = document.importNode(x.documentElement, true); n.ownerDocument === document && n.namespaceURI"),
        "urn:a"
    );
}

#[test]
fn an_iframe_has_a_document_and_a_window_of_its_own() {
    let (mut rt, mut doc) = load("<iframe id=f srcdoc=\"<p id=q>in</p><script>parent.seen = typeof document.getElementById('q')</script>\"></iframe>");
    assert_eq!(eval(&mut rt, &mut doc, "f.contentDocument.getElementById('q').textContent"), "in");
    assert_eq!(eval(&mut rt, &mut doc, "seen"), "object");
    assert_eq!(eval(&mut rt, &mut doc, "f.contentWindow !== window && f.contentWindow.Node !== Node"), "true");
    assert_eq!(eval(&mut rt, &mut doc, "f.contentWindow.frameElement === f"), "true");
}

#[test]
fn computed_style_comes_from_the_sheets() {
    let (mut rt, mut doc) = load("<style>p { color: rgb(1, 2, 3); margin-top: 7px } p::before { content: 'x'; display: block }</style><p id=p>t</p>");
    assert_eq!(eval(&mut rt, &mut doc, "getComputedStyle(p).color"), "rgb(1, 2, 3)");
    assert_eq!(eval(&mut rt, &mut doc, "getComputedStyle(p).getPropertyValue('margin-top')"), "7px");
    assert_eq!(eval(&mut rt, &mut doc, "getComputedStyle(p, '::before').display"), "block");
    assert_eq!(eval(&mut rt, &mut doc, "const s = document.createElement('style'); s.textContent = 'p { color: red }'; document.head.append(s); getComputedStyle(p).color"), "rgb(255, 0, 0)");
    assert_eq!(eval(&mut rt, &mut doc, "try { getComputedStyle(p).color = 'blue'; 'no' } catch (e) { e.name }"), "NoModificationAllowedError");
}

#[test]
fn document_write_after_loading_replaces_the_document() {
    let (mut rt, mut doc) = load("<p id=old>old</p>");
    assert_eq!(
        eval(&mut rt, &mut doc, "document.write('<p id=new>new</p><script>window.ran = (window.ran || 0) + 1</script>'); document.close(); [document.getElementById('old'), document.getElementById('new').textContent, ran].join()"),
        ",new,1"
    );
}

#[test]
fn too_few_arguments_throw_a_type_error() {
    let (mut rt, mut doc) = load("<p>x</p>");
    assert_eq!(eval(&mut rt, &mut doc, "try { document.createEvent('Event').initEvent(); 'no' } catch (e) { e.constructor.name }"), "TypeError");
    assert_eq!(eval(&mut rt, &mut doc, "try { document.body.appendChild(); 'no' } catch (e) { e.constructor.name }"), "TypeError");
}

#[test]
fn a_selection_holds_one_range() {
    let (mut rt, mut doc) = load("<p id=p>hello</p>");
    assert_eq!(
        eval(&mut rt, &mut doc, "const s = getSelection(); s.selectAllChildren(p); [s.rangeCount, s.toString(), s.type, document.getSelection() === s].join()"),
        "1,hello,Range,true"
    );
}

#[test]
fn error_stacks_name_the_script() {
    let (mut rt, mut doc) = load_with(
        "<script src=a.js></script><script>try { null.x } catch (e) { window.inline = e.stack }</script>",
        &[("http://test.local/dir/a.js", "try { null.y } catch (e) { window.external = e.stack }")],
    );
    assert_eq!(eval(&mut rt, &mut doc, "external.includes('http://test.local/dir/a.js')"), "true");
    assert_eq!(eval(&mut rt, &mut doc, "inline.includes('http://test.local/dir/page.html')"), "true");
}

#[test]
fn cssom_sheets_change_the_styles() {
    let (mut rt, mut doc) = load("<style>p { color: rgb(255, 0, 0) }</style><p id=p>t</p>");
    assert_eq!(eval(&mut rt, &mut doc, "document.styleSheets.length + ':' + document.styleSheets[0].cssRules[0].selectorText"), "1:p");
    assert_eq!(
        eval(&mut rt, &mut doc, "document.styleSheets[0].insertRule('p { color: rgb(0, 0, 255) }', 1); getComputedStyle(p).color"),
        "rgb(0, 0, 255)"
    );
    assert_eq!(
        eval(&mut rt, &mut doc, "document.styleSheets[0].cssRules[1].style.color = 'rgb(0, 128, 0)'; getComputedStyle(p).color"),
        "rgb(0, 128, 0)"
    );
    assert_eq!(eval(&mut rt, &mut doc, "document.styleSheets[0].deleteRule(1); getComputedStyle(p).color"), "rgb(255, 0, 0)");
    assert_eq!(
        eval(&mut rt, &mut doc, "const s = new CSSStyleSheet(); s.replaceSync('p { color: rgb(1, 1, 1) }'); document.adoptedStyleSheets = [s]; getComputedStyle(p).color"),
        "rgb(1, 1, 1)"
    );
    assert_eq!(
        eval(&mut rt, &mut doc, "document.adoptedStyleSheets = []; document.querySelector('style').sheet.disabled = true; getComputedStyle(p).color"),
        "rgb(0, 0, 0)"
    );
    assert_eq!(eval(&mut rt, &mut doc, "try { document.styleSheets[0].insertRule('p', 0); 'no' } catch (e) { e.name }"), "SyntaxError");
    let sheets = rt.script_sheets(&mut doc).expect("script changed sheets");
    assert!(sheets.overrides.iter().any(|o| o.disabled), "{:?}", sheets.overrides.iter().map(|o| (o.disabled, o.text.clone(), o.media.clone())).collect::<Vec<_>>());
    // A page that never touches the CSSOM holds nothing for it.
    let (mut rt2, mut doc2) = load("<style>p { color: red }</style><p>t</p>");
    assert!(rt2.script_sheets(&mut doc2).is_none());
}

#[test]
fn computed_calc_serializes_per_css_values_4() {
    let (mut rt, mut doc) = load("<p id=p style='text-indent: calc(10px + 50%)'>t</p>");
    assert_eq!(eval(&mut rt, &mut doc, "getComputedStyle(p).textIndent"), "calc(50% + 10px)");
}

#[test]
fn css_animations_fire_events_and_are_listed() {
    let html = "<style>@keyframes f { from { opacity: 0 } to { opacity: 1 } } #a { animation: f 100s linear }</style>\
        <div id=a></div><div id=b></div>\
        <script>window.log = []; a.addEventListener('animationstart', (e) => log.push(e.type + ':' + e.animationName + ':' + (e instanceof AnimationEvent)));</script>";
    let (mut rt, mut doc) = load(html);
    assert_eq!(eval(&mut rt, &mut doc, "log.join()"), "animationstart:f:true");
    assert_eq!(eval(&mut rt, &mut doc, "const l = document.getAnimations(); l.length + ':' + l[0].animationName + ':' + (l[0] instanceof CSSAnimation) + ':' + (l[0] === a.getAnimations()[0])"), "1:f:true:true");
    assert_eq!(eval(&mut rt, &mut doc, "const x = a.getAnimations()[0]; x.pause(); x.playState"), "paused");
    assert_eq!(eval(&mut rt, &mut doc, "const y = a.getAnimations()[0]; y.currentTime = 50000; getComputedStyle(a).opacity"), "0.5");
    assert_eq!(eval(&mut rt, &mut doc, "a.getAnimations()[0].cancel(); a.getAnimations().length + ':' + getComputedStyle(a).opacity"), "0:1");
    // Element.animate().
    assert_eq!(
        eval(&mut rt, &mut doc, "window.an = b.animate([{ opacity: 0.25 }, { opacity: 0.25 }], 100000); getComputedStyle(b).opacity + ':' + an.playState + ':' + an.effect.getTiming().duration"),
        "0.25:running:100000"
    );
    assert_eq!(eval(&mut rt, &mut doc, "an.finish(); an.playState"), "finished");
    assert_eq!(eval(&mut rt, &mut doc, "an.cancel(); getComputedStyle(b).opacity + ':' + an.playState"), "1:idle");
    assert_eq!(eval(&mut rt, &mut doc, "try { b.animate(null, -1); 'no' } catch (e) { e.name }"), "TypeError");
}

#[test]
fn transitions_start_on_style_change() {
    let (mut rt, mut doc) = load("<div id=d style='transition: opacity 100s linear'></div>");
    assert_eq!(
        eval(&mut rt, &mut doc, "getComputedStyle(d).opacity; d.style.opacity = '0'; const t = d.getAnimations(); t.length + ':' + t[0].transitionProperty + ':' + (t[0] instanceof CSSTransition)"),
        "1:opacity:true"
    );
}

#[test]
fn script_navigates_frames_and_cross_origin_ones_are_opaque() {
    let pages = [
        ("http://test.local/dir/a.html", "<p id=q>a</p>"),
        ("http://test.local/dir/b.html", "<p id=q>b</p>"),
    ];
    let (mut rt, mut doc) = load_with("<iframe id=f src=a.html></iframe><iframe id=g src='http://other.test/x.html'></iframe>", &pages);
    assert_eq!(eval(&mut rt, &mut doc, "f.contentDocument.getElementById('q').textContent"), "a");
    eval(&mut rt, &mut doc, "f.contentWindow.location.href = 'b.html'");
    settle(&mut rt, &mut doc);
    assert_eq!(eval(&mut rt, &mut doc, "f.contentDocument.getElementById('q').textContent"), "b");
    assert_eq!(eval(&mut rt, &mut doc, "String(g.contentDocument)"), "null");
    assert_eq!(eval(&mut rt, &mut doc, "try { g.contentWindow.document; 'no' } catch (e) { e.name }"), "SecurityError");
    assert_eq!(eval(&mut rt, &mut doc, "g.contentWindow.parent === window && g.contentWindow === g.contentWindow.self"), "true");
}

#[test]
fn location_setters_reload_and_noscript_computed_style() {
    let (mut rt, mut doc) = load("<noscript id=ns>no js</noscript>");
    assert_eq!(eval(&mut rt, &mut doc, "getComputedStyle(ns).display"), "none");
    assert_eq!(eval(&mut rt, &mut doc, "matchMedia('(scripting: enabled)').matches"), "true");

    eval(&mut rt, &mut doc, "window.location = 'next.html'");
    assert_eq!(
        rt.take_navigation_request().as_deref(),
        Some("http://test.local/dir/next.html")
    );

    eval(&mut rt, &mut doc, "document.location = '/root.html'");
    assert_eq!(
        rt.take_navigation_request().as_deref(),
        Some("http://test.local/root.html")
    );

    eval(&mut rt, &mut doc, "location.replace('/replaced?k=1')");
    assert_eq!(
        rt.take_navigation_request().as_deref(),
        Some("http://test.local/replaced?k=1")
    );

    eval(&mut rt, &mut doc, "location.reload()");
    assert_eq!(
        rt.take_navigation_request().as_deref(),
        Some("http://test.local/dir/page.html")
    );

    eval(&mut rt, &mut doc, "location.search = '?q=rust'");
    assert_eq!(
        rt.take_navigation_request().as_deref(),
        Some("http://test.local/dir/page.html?q=rust")
    );

    eval(&mut rt, &mut doc, "location.pathname = '/other'");
    assert_eq!(
        rt.take_navigation_request().as_deref(),
        Some("http://test.local/other")
    );

    // No misleading "is not supported" warnings logged for location navigations.
    assert!(
        rt.take_console()
            .iter()
            .all(|m| !m.text.contains("is not supported"))
    );
}

#[test]
fn inner_text_skips_style_script_and_hidden_elements() {
    let (mut rt, mut doc) = load(
        "<style id=s>body { color: red; }</style>\
         <script>window.__ignored = 1;</script>\
         <noscript>no js</noscript>\
         <div id=root>\
           <style>.hidden { display: none }</style>\
           <p>Hello <span>world</span></p>\
           <p class=hidden>secret</p>\
           <p style='visibility:hidden'>ghost<b style='visibility:visible'>visible</b></p>\
           <div>line1<br>line2</div>\
           <pre>  keep  spaces\n  here</pre>\
           <span style='text-transform:uppercase'>loud</span>\
         </div>",
    );

    let body_text = eval(&mut rt, &mut doc, "document.body.innerText");
    assert!(
        !body_text.contains("color: red") && !body_text.contains(".hidden"),
        "innerText must exclude <style> text, got: {body_text:?}"
    );
    assert!(
        !body_text.contains("__ignored"),
        "innerText must exclude <script> text, got: {body_text:?}"
    );
    assert!(
        !body_text.contains("no js"),
        "innerText must exclude <noscript> when scripting is enabled, got: {body_text:?}"
    );
    assert!(
        !body_text.contains("secret") && !body_text.contains("ghost"),
        "innerText must exclude display:none and visibility:hidden text, got: {body_text:?}"
    );
    assert!(body_text.contains("Hello world"), "got: {body_text:?}");
    assert!(body_text.contains("visible"), "got: {body_text:?}");
    assert!(body_text.contains("line1\nline2"), "got: {body_text:?}");
    assert!(body_text.contains("  keep  spaces\n  here"), "got: {body_text:?}");
    assert!(body_text.contains("LOUD"), "got: {body_text:?}");

    // Directly reading innerText on a non-rendered or detached element falls back to textContent.
    assert_eq!(
        eval(&mut rt, &mut doc, "document.getElementById('s').innerText"),
        "body { color: red; }"
    );
    assert_eq!(
        eval(
            &mut rt,
            &mut doc,
            "(() => { const d = document.createElement('div'); d.innerHTML = '<style>x{}</style>ok'; return d.innerText; })()"
        ),
        "x{}ok"
    );
}

#[test]
fn running_css_animation_keeps_style_cache_warm_during_reads() {
    let mut html = String::from(
        "<style>@keyframes pulse { from { opacity: 0.2; } to { opacity: 1; } }\
         #dot { animation: pulse 2s linear infinite; }\
         .row { display: block; color: #123456; padding: 2px; }</style>\
         <div id=dot></div>",
    );
    for i in 0..250 {
        html.push_str(&format!("<div class=row id=r{i}>row {i}</div>"));
    }
    let (mut rt, mut doc) = load(&html);
    rt.set_host_animations();

    // Prime the animation once so it is actively running.
    let initial_opacity = eval(&mut rt, &mut doc, "getComputedStyle(dot).opacity");
    assert!(!initial_opacity.is_empty());

    // Reading computed styles across all 250 elements in one evaluation must
    // reuse StyleCache rather than restyling the entire page on every read.
    let started = std::time::Instant::now();
    let count = eval(
        &mut rt,
        &mut doc,
        "(() => { \
            const rows = document.querySelectorAll('.row'); \
            let n = 0; \
            for (let i = 0; i < rows.length; i++) { \
                const cs = getComputedStyle(rows[i]); \
                if (cs.display === 'block' && cs.visibility === 'visible') n++; \
            } \
            return n; \
        })()",
    );
    let elapsed = started.elapsed();
    assert_eq!(count, "250");
    assert!(
        elapsed < Duration::from_secs(2),
        "250 getComputedStyle reads while animating took {elapsed:?} (style cache defeated?)"
    );

    // Advancing the timeline explicitly across frames still updates animated styles.
    std::thread::sleep(Duration::from_millis(30));
    assert!(rt.tick_animations());
    let later_opacity = eval(&mut rt, &mut doc, "getComputedStyle(dot).opacity");
    assert_ne!(
        initial_opacity, later_opacity,
        "explicit animation tick should advance animated computed style"
    );
}

#[test]
fn history_push_state_popstate_and_cross_document_requests() {
    let (mut rt, mut doc) = load("<div id=out></div>");
    rt.set_history_length(2);
    assert_eq!(eval(&mut rt, &mut doc, "history.length"), "2");

    eval(
        &mut rt,
        &mut doc,
        "window.events = []; \
         window.addEventListener('popstate', e => events.push('pop:' + JSON.stringify(e.state) + ':' + location.pathname + location.hash)); \
         window.addEventListener('hashchange', e => events.push('hash:' + location.hash));",
    );

    // Same-document pushState + replaceState + in-document back/forward.
    eval(
        &mut rt,
        &mut doc,
        "history.pushState({ step: 1 }, '', '/dir/step1#s1'); \
         history.replaceState({ step: 2 }, '', '/dir/step2#s2'); \
         history.pushState({ step: 3 }, '', '/dir/step2#s3');",
    );
    assert_eq!(eval(&mut rt, &mut doc, "location.pathname + location.hash"), "/dir/step2#s3");
    assert_eq!(eval(&mut rt, &mut doc, "history.state.step"), "3");
    assert_eq!(eval(&mut rt, &mut doc, "history.length"), "4");
    assert_eq!(rt.take_history_request(), None);

    // Same-pathname fragment transition fires both popstate and hashchange.
    eval(&mut rt, &mut doc, "history.back()");
    settle(&mut rt, &mut doc);
    assert_eq!(rt.take_history_request(), None, "in-document back must not request cross-doc nav");
    assert_eq!(eval(&mut rt, &mut doc, "location.pathname + location.hash"), "/dir/step2#s2");
    assert_eq!(eval(&mut rt, &mut doc, "history.state.step"), "2");
    let log = eval(&mut rt, &mut doc, "events.join('|')");
    assert!(log.contains("pop:{\"step\":2}:/dir/step2#s2"), "expected popstate, got: {log}");
    assert!(log.contains("hash:#s2"), "expected hashchange, got: {log}");

    // Pathname transition back to initial entry fires popstate.
    eval(&mut rt, &mut doc, "history.back()");
    settle(&mut rt, &mut doc);
    assert_eq!(rt.take_history_request(), None);
    assert_eq!(eval(&mut rt, &mut doc, "location.pathname"), "/dir/page.html");
    assert_eq!(eval(&mut rt, &mut doc, "String(history.state)"), "null");

    // Going back past the initial in-document entry requests cross-document traversal.
    eval(&mut rt, &mut doc, "history.back()");
    assert_eq!(rt.take_history_request(), Some(-1));

    // Going forward returns to the pushed in-document entry.
    eval(&mut rt, &mut doc, "history.forward()");
    settle(&mut rt, &mut doc);
    assert_eq!(rt.take_history_request(), None);
    assert_eq!(eval(&mut rt, &mut doc, "location.pathname + location.hash"), "/dir/step2#s2");
    assert_eq!(eval(&mut rt, &mut doc, "history.state.step"), "2");

    // Going forward past the end requests cross-document forward.
    eval(&mut rt, &mut doc, "history.go(2)");
    assert_eq!(rt.take_history_request(), Some(1));

    // history.go(0) requests reload (delta 0).
    eval(&mut rt, &mut doc, "history.go(0)");
    assert_eq!(rt.take_history_request(), Some(0));
}

#[test]
fn fragment_links_and_location_hash_request_scroll() {
    struct TargetLayout {
        target_id: Option<feather_dom::NodeId>,
    }
    impl feather_runtime::PageLayout for TargetLayout {
        fn update(
            &mut self,
            document: &Document,
            _styles: &feather_style::Styles,
            _viewport: (u32, u32),
            _generation: u64,
        ) {
            self.target_id = None;
            let mut stack = vec![document.root()];
            while let Some(n) = stack.pop() {
                if document.attribute(n, feather_dom::atom::ID) == Some("target") {
                    self.target_id = Some(n);
                    break;
                }
                let mut child = document.first_child(n);
                while let Some(c) = child {
                    stack.push(c);
                    child = document.next_sibling(c);
                }
            }
        }
        fn boxes(&self, node: feather_dom::NodeId) -> Vec<[f32; 4]> {
            if Some(node) == self.target_id {
                vec![[0.0, 950.0, 200.0, 40.0]]
            } else {
                vec![[0.0, 0.0, 200.0, 20.0]]
            }
        }
        fn element_at(
            &self,
            _x: f32,
            _y: f32,
            _scroll: (f32, f32),
            _scrolls: &[(feather_dom::NodeId, (f32, f32))],
        ) -> Option<feather_dom::NodeId> {
            None
        }
        fn page_size(&self) -> (f32, f32) {
            (1024.0, 2000.0)
        }
        fn scroll_area(&self, _node: feather_dom::NodeId) -> Option<([f32; 4], (f32, f32))> {
            None
        }
    }

    let (mut rt, mut doc) = load("<a id=jump href='#target'>Jump</a><div id=target>Here</div>");
    rt.set_layout(Box::new(TargetLayout { target_id: None }));

    eval(&mut rt, &mut doc, "document.getElementById('jump').click()");
    assert_eq!(rt.take_scroll_request(), Some((0.0, 950.0)));
    assert_eq!(eval(&mut rt, &mut doc, "location.hash"), "#target");

    eval(&mut rt, &mut doc, "location.hash = '#top'");
    assert_eq!(rt.take_scroll_request(), Some((0.0, 0.0)));
}

#[test]
fn uncaught_exceptions_emit_structured_records_separately_from_console() {
    let html = "<script>console.log('before');\nfunction fail() { throw new TypeError('bad arg'); }\nfail();</script>\
        <script>throw 'raw-boom';</script>";
    let (mut rt, mut doc) = load(html);

    // errors() remains populated for backwards compatibility.
    assert_eq!(rt.errors().len(), 2);
    assert_eq!(rt.errors()[0], "TypeError: bad arg");
    assert_eq!(rt.errors()[1], "raw-boom");

    let exceptions = rt.take_exceptions();
    assert_eq!(exceptions.len(), 2, "{exceptions:?}");
    assert_eq!(exceptions[0].name, "TypeError");
    assert_eq!(exceptions[0].message, "bad arg");
    assert_eq!(exceptions[0].text, "Uncaught TypeError: bad arg");
    assert_eq!(exceptions[0].line, 1);
    assert!(!exceptions[0].url.is_empty());

    assert_eq!(exceptions[1].name, "");
    assert_eq!(exceptions[1].message, "raw-boom");
    assert_eq!(exceptions[1].text, "Uncaught raw-boom");

    // Drained on take.
    assert!(rt.take_exceptions().is_empty());

    // Async uncaught exceptions are captured too, while console.log stays distinct.
    eval(
        &mut rt,
        &mut doc,
        "setTimeout(() => { console.warn('in-timer'); throw new RangeError('out of bounds'); }, 0)",
    );
    settle(&mut rt, &mut doc);
    let async_exc = rt.take_exceptions();
    assert_eq!(async_exc.len(), 1, "{async_exc:?}");
    assert_eq!(async_exc[0].name, "RangeError");
    assert_eq!(async_exc[0].message, "out of bounds");
    assert_eq!(async_exc[0].text, "Uncaught RangeError: out of bounds");

    // A canceled window.onerror suppresses the uncaught exception record.
    let (mut rt_handled, _doc_handled) = load(
        "<script>window.onerror = () => true;</script><script>throw new Error('suppressed');</script>",
    );
    assert!(rt_handled.errors().is_empty());
    assert!(rt_handled.take_exceptions().is_empty());
}
