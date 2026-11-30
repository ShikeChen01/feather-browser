//! The network and file interfaces end to end: `fetch`, `XMLHttpRequest`,
//! `Blob`, `FileReader`, `TextEncoder`/`TextDecoder`, storage, cookies and
//! the Content Security Policy, over an in-process transport.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use feather_dom::Document;
use feather_fetch::{Fetcher, Transport};
use feather_runtime::{Network, Runtime, RuntimeOptions};

/// Answers every request from a fixed table, and records what it saw.
/// What the transport saw: method, URL, headers, body.
type Seen = (String, String, Vec<(String, String)>, Vec<u8>);

struct Table {
    seen: Mutex<Vec<Seen>>,
}

impl Transport for Table {
    fn send(&self, request: &feather_net::Request<'_>) -> Result<feather_net::Response, feather_net::Error> {
        let headers: Vec<(String, String)> = request.headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        if let Ok(mut s) = self.seen.lock() {
            s.push((request.method.to_string(), request.url.to_string(), headers.clone(), request.body.unwrap_or(&[]).to_vec()));
        }
        let path = request.url.split_once("test.local").map_or("", |(_, p)| p);
        let (status, text, headers, body): (u16, &str, Vec<(&str, &str)>, Vec<u8>) = match path {
            "/hello.txt" => (200, "OK", vec![("Content-Type", "text/plain")], b"hello".to_vec()),
            "/data.json" => (200, "OK", vec![("Content-Type", "application/json")], br#"{"a":[1,2]}"#.to_vec()),
            "/cookie" => (200, "OK", vec![("Set-Cookie", "a=1; Path=/"), ("Set-Cookie", "secret=2; Path=/; HttpOnly")], Vec::new()),
            "/echo" => {
                let body = request.body.unwrap_or(&[]).to_vec();
                (200, "OK", vec![("Content-Type", "application/octet-stream")], body)
            }
            "/doc.xml" => (200, "OK", vec![("Content-Type", "text/xml")], b"<root><a>x</a></root>".to_vec()),
            "/events" => (200, "OK", vec![("Content-Type", "text/event-stream")], b"data: one\n\nevent: two\ndata: 2\nid: 7\n\n".to_vec()),
            "/nosniff.js" => (200, "OK", vec![("Content-Type", "text/plain"), ("X-Content-Type-Options", "nosniff")], b"window.sniffed = 1;".to_vec()),
            "/image.js" => (200, "OK", vec![("Content-Type", "image/png")], b"window.imaged = 1;".to_vec()),
            "/script.js" => (200, "OK", vec![("Content-Type", "text/javascript")], b"window.loaded = 'yes';".to_vec()),
            _ => (404, "Not Found", vec![("Content-Type", "text/plain")], b"no".to_vec()),
        };
        Ok(feather_net::Response {
            url: request.url.to_string(),
            status,
            status_text: text.to_string(),
            headers: headers.into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            body,
        })
    }
}

fn runtime(csp: &[(&str, bool)]) -> (Runtime, Arc<Table>, Fetcher) {
    let table = Arc::new(Table { seen: Mutex::new(Vec::new()) });
    let fetcher = Fetcher::new("feather-test").expect("fetcher").with_transport(table.clone());
    let options = RuntimeOptions {
        url: "http://test.local/dir/page.html".into(),
        task_time: Duration::from_millis(2000),
        ..RuntimeOptions::default()
    };
    let mut rt = Runtime::new(options, None).expect("runtime");
    rt.set_network(Network {
        fetcher: Some(fetcher.clone()),
        csp: csp.iter().map(|(v, r)| (v.to_string(), *r)).collect(),
        ..Network::default()
    });
    (rt, table, fetcher)
}

fn load(rt: &mut Runtime, html: &str) -> Document {
    let mut doc = rt.parse_document(html);
    rt.finish_parsing(&mut doc);
    settle(rt, &mut doc);
    doc
}

fn settle(rt: &mut Runtime, doc: &mut Document) {
    for _ in 0..400 {
        rt.run_until_idle(doc, Duration::from_secs(2));
        match rt.next_wakeup_ms() {
            Some(ms) if ms <= 50 => std::thread::sleep(Duration::from_millis(ms.max(1))),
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

/// Runs `src`, which sets `window.out`, then waits for the network and
/// reads `out`.
fn run(rt: &mut Runtime, doc: &mut Document, src: &str) -> String {
    eval(rt, doc, "window.out = undefined");
    let r = eval(rt, doc, &format!("{{ {src} }}"));
    if r.starts_with("threw") {
        return r;
    }
    settle(rt, doc);
    eval(rt, doc, "String(window.out)")
}

#[test]
fn text_encoder_and_decoder() {
    let (mut rt, _, _) = runtime(&[]);
    let mut doc = load(&mut rt, "<p>");
    assert_eq!(eval(&mut rt, &mut doc, "Array.from(new TextEncoder().encode('h\u{e9}')).join()"), "104,195,169");
    assert_eq!(eval(&mut rt, &mut doc, "new TextDecoder().decode(new Uint8Array([0xEF,0xBB,0xBF,104,0xC3,0xA9]))"), "h\u{e9}");
    assert_eq!(
        eval(&mut rt, &mut doc, "{ const d = new TextDecoder(); d.decode(new Uint8Array([0xE2, 0x82]), {stream: true}) + d.decode(new Uint8Array([0xAC])) }"),
        "\u{20ac}"
    );
    assert_eq!(eval(&mut rt, &mut doc, "new TextDecoder('latin1').encoding"), "windows-1252");
    assert_eq!(eval(&mut rt, &mut doc, "try { new TextDecoder('utf-8', {fatal: true}).decode(new Uint8Array([0xFF])) } catch (e) { e.name }"), "TypeError");
    assert_eq!(eval(&mut rt, &mut doc, "JSON.stringify(new TextEncoder().encodeInto('ab\u{20ac}', new Uint8Array(4)))"), r#"{"read":2,"written":2}"#);
}

#[test]
fn blobs_and_file_reader() {
    let (mut rt, _, _) = runtime(&[]);
    let mut doc = load(&mut rt, "<p>");
    assert_eq!(eval(&mut rt, &mut doc, "{ const b = new Blob(['ab', new Uint8Array([99])], {type: 'Text/Plain'}); b.size + ' ' + b.type }"), "3 text/plain");
    assert_eq!(run(&mut rt, &mut doc, "new Blob(['hello']).slice(1, -1).text().then(t => window.out = t)"), "ell");
    assert_eq!(
        run(&mut rt, &mut doc, "const r = new FileReader(); const ev = []; r.onloadstart = () => ev.push('start'); r.onload = () => ev.push('load:' + r.result); r.onloadend = () => { ev.push('end'); window.out = ev.join(); }; r.readAsDataURL(new Blob(['hi'], {type: 'text/plain'}))"),
        "start,load:data:text/plain;base64,aGk=,end"
    );
    assert_eq!(eval(&mut rt, &mut doc, "{ const f = new File(['x'], 'a.txt', {lastModified: 5}); f.name + f.lastModified + (f instanceof Blob) }"), "a.txt5true");
    assert_eq!(run(&mut rt, &mut doc, "const u = URL.createObjectURL(new Blob(['blobby'])); fetch(u).then(r => r.text()).then(t => window.out = u.startsWith('blob:http://test.local/') + t)"), "trueblobby");
}

#[test]
fn fetch_and_bodies() {
    let (mut rt, table, _) = runtime(&[]);
    let mut doc = load(&mut rt, "<p>");
    assert_eq!(
        run(&mut rt, &mut doc, "fetch('/hello.txt').then(r => r.text().then(t => window.out = [r.status, r.statusText, r.ok, r.headers.get('content-type'), r.url, t].join('|')))"),
        "200|OK|true|text/plain|http://test.local/hello.txt|hello"
    );
    assert_eq!(run(&mut rt, &mut doc, "fetch('../data.json').then(r => r.json()).then(j => window.out = j.a[1])"), "2");
    assert_eq!(run(&mut rt, &mut doc, "fetch('/missing').then(r => window.out = r.status + r.statusText)"), "404Not Found");
    assert_eq!(
        run(&mut rt, &mut doc, "fetch('/echo', {method: 'POST', body: new Uint8Array([1, 2, 3])}).then(r => r.arrayBuffer()).then(b => window.out = new Uint8Array(b).join())"),
        "1,2,3"
    );
    let seen = table.seen.lock().unwrap();
    let post = seen.iter().find(|(m, ..)| m == "POST").expect("a POST");
    assert_eq!(post.3, vec![1, 2, 3]);
    drop(seen);
    assert_eq!(
        run(&mut rt, &mut doc, "fetch('/hello.txt').then(r => r.body.getReader().read()).then(c => window.out = c.value.length + '' + c.done)"),
        "5false"
    );
    assert_eq!(
        run(&mut rt, &mut doc, "const c = new AbortController(); fetch('/hello.txt', {signal: c.signal}).catch(e => window.out = e.name); c.abort()"),
        "AbortError"
    );
    assert_eq!(run(&mut rt, &mut doc, "fetch('data:text/plain;base64,aGk=').then(r => r.text()).then(t => window.out = t)"), "hi");
    assert_eq!(eval(&mut rt, &mut doc, "{ const h = new Headers([['B', '2'], ['a', '1']]); h.append('a', '3'); [...h].join(';') }"), "a,1, 3;b,2");
    assert_eq!(eval(&mut rt, &mut doc, "new Request('/x', {method: 'post'}).method + new Response(null, {status: 201}).status"), "POST201");
}

#[test]
fn xml_http_request() {
    let (mut rt, _, _) = runtime(&[]);
    let mut doc = load(&mut rt, "<p>");
    assert_eq!(
        eval(&mut rt, &mut doc, "{ const x = new XMLHttpRequest(); x.open('GET', '/hello.txt', false); x.send(); x.status + x.responseText + x.readyState }"),
        "200hello4"
    );
    assert_eq!(
        run(&mut rt, &mut doc, "const x = new XMLHttpRequest(); const s = []; x.onreadystatechange = () => s.push(x.readyState); x.onloadend = () => window.out = s.join() + ':' + x.response.a.length; x.responseType = 'json'; x.open('GET', '/data.json'); x.send()"),
        "1,2,3,4:2"
    );
    assert_eq!(
        run(&mut rt, &mut doc, "const x = new XMLHttpRequest(); x.onload = () => window.out = x.responseXML.documentElement.firstChild.textContent; x.open('GET', '/doc.xml'); x.send()"),
        "x"
    );
    assert_eq!(
        run(&mut rt, &mut doc, "const x = new XMLHttpRequest(); x.responseType = 'arraybuffer'; x.onload = () => window.out = new Uint8Array(x.response).join(); x.open('POST', '/echo'); x.send(new Blob([new Uint8Array([7, 8])]))"),
        "7,8"
    );
    assert_eq!(
        run(&mut rt, &mut doc, "const x = new XMLHttpRequest(); x.onabort = () => window.out = 'aborted' + x.readyState; x.open('GET', '/hello.txt'); x.send(); x.abort()"),
        "aborted4"
    );
}

#[test]
fn event_source() {
    let (mut rt, _, _) = runtime(&[]);
    let mut doc = load(&mut rt, "<p>");
    assert_eq!(
        run(&mut rt, &mut doc, "const s = new EventSource('/events'); const got = []; s.onmessage = e => got.push(e.data); s.addEventListener('two', e => { got.push(e.data + '#' + e.lastEventId); s.close(); window.out = got.join(); })"),
        "one,2#7"
    );
}

#[test]
fn cookies_go_through_the_jar() {
    let (mut rt, table, fetcher) = runtime(&[]);
    let mut doc = load(&mut rt, "<p>");
    assert_eq!(run(&mut rt, &mut doc, "fetch('/cookie').then(() => window.out = document.cookie)"), "a=1");
    eval(&mut rt, &mut doc, "document.cookie = 'b=2; path=/'");
    let url = feather_url::Url::parse("http://test.local/x", None).unwrap();
    let all = fetcher.document_cookie(&url, 0);
    assert!(all.contains("b=2"), "{all}");
    assert_eq!(run(&mut rt, &mut doc, "fetch('/hello.txt').then(() => window.out = 1)"), "1");
    let seen = table.seen.lock().unwrap();
    let last = seen.last().unwrap();
    let cookie = last.2.iter().find(|(k, _)| k.eq_ignore_ascii_case("cookie")).map(|(_, v)| v.clone()).unwrap_or_default();
    assert!(cookie.contains("secret=2") && cookie.contains("b=2"), "{cookie}");
}

#[test]
fn storage_is_shared_and_fires_events() {
    let (mut rt, _, _) = runtime(&[]);
    let mut doc = load(&mut rt, "<iframe srcdoc='<p>'></iframe>");
    settle(&mut rt, &mut doc);
    assert_eq!(
        run(&mut rt, &mut doc, "const w = document.querySelector('iframe').contentWindow; w.addEventListener('storage', e => window.out = [e.key, e.oldValue, e.newValue, e.storageArea === w.localStorage].join()); localStorage.setItem('k', 'v')"),
        "k,,v,true"
    );
    assert_eq!(eval(&mut rt, &mut doc, "document.querySelector('iframe').contentWindow.localStorage.getItem('k') + sessionStorage.length"), "v0");
}

#[test]
fn csp_blocks_inline_script_and_eval() {
    let (mut rt, _, _) = runtime(&[("script-src 'nonce-abc'; connect-src 'none'", false)]);
    let mut doc = load(
        &mut rt,
        "<script>window.bad = 1</script><script nonce=abc>window.good = 1; window.v = []; document.addEventListener('securitypolicyviolation', e => v.push(e.effectiveDirective));</script><script nonce=abc>try { eval('1'); window.ev = 'ran' } catch (e) { window.ev = e.name }</script>",
    );
    assert_eq!(eval(&mut rt, &mut doc, "typeof window.bad + window.good + window.ev"), "undefined1EvalError");
    assert_eq!(run(&mut rt, &mut doc, "fetch('/hello.txt').catch(e => window.out = e.name)"), "TypeError");
    assert_eq!(eval(&mut rt, &mut doc, "v.join()"), "script-src-elem,script-src,connect-src");
}

#[test]
fn csp_report_only_runs_and_reports() {
    let (mut rt, _, _) = runtime(&[("script-src 'none'", true)]);
    let mut doc = load(&mut rt, "<script>window.ran = 1</script>");
    assert_eq!(eval(&mut rt, &mut doc, "String(window.ran)"), "1");
}

#[test]
fn script_integrity() {
    let (mut rt, _, _) = runtime(&[]);
    let mut doc = load(
        &mut rt,
        "<script src=/script.js integrity='sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA='></script><script>window.first = String(window.loaded)</script><script src=/script.js></script>",
    );
    assert_eq!(eval(&mut rt, &mut doc, "window.first + window.loaded"), "undefinedyes");
}

#[test]
fn scripts_with_the_wrong_mime_type_are_blocked() {
    let (mut rt, _, _) = runtime(&[]);
    let mut doc = load(
        &mut rt,
        "<script src=/nosniff.js onerror='window.e1 = 1'></script><script src=/image.js onerror='window.e2 = 1'></script>",
    );
    assert_eq!(eval(&mut rt, &mut doc, "[window.sniffed, window.imaged, window.e1, window.e2].join()"), ",,1,1");
}
