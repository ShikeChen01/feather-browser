//! Pages with scripts: what the scripts do to the tree is what is drawn.

use std::path::PathBuf;

use feather_viewer::{RenderOptions, Scripting, address_of_file, load, load_scripted, render};

/// A folder of its own under the system's temporary folder.
fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("feather-viewer-scripts-{name}-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn color_at(drawn: &feather_viewer::Rendered, x: usize, y: usize) -> [u8; 3] {
    let pixels = drawn.surface.read_pixels().unwrap();
    let i = (y * drawn.surface.width() as usize + x) * 4;
    [pixels[i], pixels[i + 1], pixels[i + 2]]
}

const PAGE: &str = "<!doctype html><style>body { margin: 0 } div { width: 100px; height: 100px; background: red }</style>
<div id=box></div><div id=late></div>
<script src=app.js></script>
<script>
  box.style.background = 'rgb(0, 128, 0)';
  setTimeout(() => { late.style.background = 'rgb(0, 0, 255)' }, 10);
  document.title = 'scripted';
</script>";

const APP: &str = "document.body.appendChild(document.createElement('p')).textContent = 'from app.js';";

#[test]
fn a_script_that_changes_the_page_shows_in_the_picture() {
    let dir = folder("draw");
    std::fs::write(dir.join("page.html"), PAGE).unwrap();
    std::fs::write(dir.join("app.js"), APP).unwrap();
    let address = address_of_file(&dir.join("page.html")).unwrap();
    let client = feather_net::Client::new("FeatherViewerTest/1.0").unwrap();
    let options = RenderOptions {
        width: 200,
        height: 300,
        scale: 1.0,
        ..RenderOptions::default()
    };

    let mut page = load_scripted(&client, &address, &Scripting::default()).unwrap();
    let script = page.script.as_mut().expect("an HTML page loaded with scripting has scripts");
    assert!(script.errors().is_empty(), "{:?}", script.errors());
    assert_eq!(feather_viewer::title(&page.document).as_deref(), Some("scripted"));
    assert!(feather_viewer::text_content(&page.document, page.document.root()).contains("from app.js"));
    let drawn = render(&page, &client, &options).unwrap();
    assert_eq!(color_at(&drawn, 50, 50), [0, 128, 0], "the inline script's colour");
    assert_eq!(color_at(&drawn, 50, 150), [0, 0, 255], "the timer's colour, run before drawing");

    // Without scripts the page is as the markup says.
    let plain = load(&client, &address).unwrap();
    assert!(plain.script.is_none());
    let drawn = render(&plain, &client, &options).unwrap();
    assert_eq!(color_at(&drawn, 50, 50), [255, 0, 0]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn script_keeps_running_after_load() {
    let dir = folder("later");
    std::fs::write(
        dir.join("page.html"),
        "<p id=p>0</p><script>let n = 0; const id = setInterval(() => { p.textContent = ++n; if (n == 3) clearInterval(id) }, 300)</script>",
    )
    .unwrap();
    let address = address_of_file(&dir.join("page.html")).unwrap();
    let client = feather_net::Client::new("FeatherViewerTest/1.0").unwrap();
    let settings = Scripting {
        settle: std::time::Duration::ZERO,
        ..Scripting::default()
    };
    let mut page = load_scripted(&client, &address, &settings).unwrap();
    let script = page.script.as_mut().unwrap();
    script.mark_drawn(&page.document);
    assert!(script.wakeup().is_some());
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_secs(5) {
        if let Some(wait) = script.wakeup() {
            std::thread::sleep(wait.min(std::time::Duration::from_millis(50)));
        }
        script.run_due(&mut page.document, true);
        if script.wakeup().is_none() {
            break;
        }
    }
    assert!(script.changed(&page.document));
    let e = script.evaluate(&mut page.document, "document.getElementById('p').textContent");
    assert_eq!(e.text, "3");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_page_that_never_stops_is_stopped() {
    let dir = folder("loop");
    std::fs::write(dir.join("page.html"), "<p>before</p><script>for (;;) {}</script><p id=after>after</p>").unwrap();
    let address = address_of_file(&dir.join("page.html")).unwrap();
    let client = feather_net::Client::new("FeatherViewerTest/1.0").unwrap();
    let started = std::time::Instant::now();
    let mut page = load_scripted(&client, &address, &Scripting::default()).unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(15));
    let script = page.script.as_mut().unwrap();
    assert!(!script.errors().is_empty());
    let e = script.evaluate(&mut page.document, "document.getElementById('after').textContent");
    assert_eq!(e.text, "after");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A scripted page with its picture, used through [`Interaction`].
struct Used {
    page: feather_viewer::Page,
    drawn: feather_viewer::Rendered,
    state: feather_viewer::Interaction,
}

impl Used {
    fn open(name: &str, html: &str) -> Used {
        let dir = folder(name);
        std::fs::write(dir.join("page.html"), html).unwrap();
        std::fs::write(dir.join("next.html"), "<title>next</title>").unwrap();
        let address = address_of_file(&dir.join("page.html")).unwrap();
        let client = feather_net::Client::new("FeatherViewerTest/1.0").unwrap();
        let page = load_scripted(&client, &address, &Scripting::default()).unwrap();
        let state = feather_viewer::Interaction::for_page(&page);
        let mut session = feather_viewer::BrowserSession::from_client(client);
        let options = RenderOptions {
            width: 300,
            height: 200,
            scale: 1.0,
            ..RenderOptions::default()
        };
        let mut cache = feather_viewer::RenderCache::new();
        let drawn = session.render_interactive(&page, &options, &mut cache, &state, None).unwrap();
        Used { page, drawn, state }
    }

    fn pointer(&self, id: &str) -> feather_viewer::Pointer {
        let node = self.page.document.element_by_id(id).unwrap();
        let rect = self.drawn.layout.border_box(node).unwrap();
        let (x, y) = (rect.x + rect.width / 2.0, rect.y + rect.height / 2.0);
        feather_viewer::Pointer {
            hit: feather_viewer::hit_at(&self.page.document, &self.drawn.layout, x, y, (0.0, 0.0), &[]),
            x,
            y,
            ..feather_viewer::Pointer::default()
        }
    }

    fn click(&mut self, id: &str) -> feather_viewer::Action {
        use feather_viewer::PointerKind;
        let pointer = self.pointer(id);
        self.state.pointer(&mut self.page, PointerKind::Move, &pointer);
        self.state.pointer(&mut self.page, PointerKind::Down, &pointer);
        self.state.pointer(&mut self.page, PointerKind::Up, &pointer).action
    }

    fn eval(&mut self, source: &str) -> String {
        let script = self.page.script.as_mut().unwrap();
        script.evaluate(&mut self.page.document, source).text
    }
}

#[test]
fn the_pointer_and_keys_reach_the_page_s_scripts_in_order() {
    let mut used = Used::open(
        "events",
        "<!doctype html><style>body { margin: 0 } button { width: 100px; height: 40px }</style>\
         <button id=b>go</button><input id=t>\
         <script>window.log = []; for (const ty of ['pointerdown','mousedown','focus','pointerup','mouseup','click','keydown','keypress','beforeinput','input','keyup'])\
           for (const el of [b, t]) el.addEventListener(ty, e => log.push(ty + '@' + el.id + (e.isTrusted ? '' : '!')))</script>",
    );
    assert_eq!(used.click("b"), feather_viewer::Action::None);
    assert_eq!(used.eval("log.join(' ')"), "pointerdown@b mousedown@b focus@b pointerup@b mouseup@b click@b");
    used.eval("log = []; t.focus(); log = []");
    let key = feather_viewer::Key {
        vk: feather_viewer::key::A,
        ..feather_viewer::Key::default()
    };
    used.state.key(&mut used.page, &key);
    let typed = used.state.typed(&mut used.page, "a", feather_viewer::Modifiers::default());
    used.state.key_up(&mut used.page, &key);
    assert!(typed.changes.forms);
    assert_eq!(used.eval("log.join(' ')"), "keydown@t keypress@t beforeinput@t input@t keyup@t");
    // What was typed is in the state layout paints from.
    let t = used.page.document.element_by_id("t").unwrap();
    assert_eq!(used.state.forms.value(&used.page.document, t), "a");
    assert_eq!(used.state.focused(), Some(t));
}

#[test]
fn canceled_events_stop_the_default_actions() {
    let page = "<!doctype html><style>body { margin: 0 } a, label { display: block; height: 40px }</style>\
         <a id=l href=next.html>next</a><label id=lab><input id=c type=checkbox> tick</label>\
         <script>window.cancel = true; l.onclick = c.onclick = e => { if (cancel) e.preventDefault() }</script>";
    let mut used = Used::open("cancel", page);
    assert_eq!(used.click("l"), feather_viewer::Action::None, "a canceled link click goes nowhere");
    used.click("c");
    let c = used.page.document.element_by_id("c").unwrap();
    assert!(!used.state.forms.is_checked(&used.page.document, c), "a canceled click unticks again");
    used.eval("cancel = false");
    match used.click("l") {
        feather_viewer::Action::Navigate(url) => assert!(url.href().ends_with("/next.html"), "{url:?}"),
        other => panic!("expected a navigation, got {other:?}"),
    }
    used.click("lab");
    assert!(used.state.forms.is_checked(&used.page.document, c), "the label ticks its checkbox");
    assert_eq!(used.eval("c.checked"), "true");
}

#[test]
fn values_set_by_script_are_what_the_controls_show() {
    let used = Used::open(
        "values",
        "<!doctype html><input id=t><input id=c type=checkbox><select id=s><option>a<option>b</select>\
         <script>t.value = 'from script'; c.checked = true; s.selectedIndex = 1</script>",
    );
    let doc = &used.page.document;
    let (t, c, s) = (doc.element_by_id("t").unwrap(), doc.element_by_id("c").unwrap(), doc.element_by_id("s").unwrap());
    assert_eq!(used.state.forms.value(doc, t), "from script");
    assert!(used.state.forms.is_checked(doc, c));
    assert_eq!(used.state.forms.selected_option_indices(doc, s), vec![1]);
}

/// Serves a page whose script uses `XMLHttpRequest` and `document.cookie`
/// against a cookie the server set, on a local server.
fn serve_session_page() -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = vec![0u8; 8192];
            let n = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).to_string();
            let path = request.split(' ').nth(1).unwrap_or("/").to_string();
            let cookie = request
                .lines()
                .find_map(|l| l.strip_prefix("Cookie: ").or_else(|| l.strip_prefix("cookie: ")))
                .unwrap_or("")
                .to_string();
            let (headers, body) = if path == "/data" {
                ("Content-Type: text/plain\r\n".to_string(), format!("cookie={cookie}"))
            } else {
                (
                    "Content-Type: text/html\r\nSet-Cookie: s=1; Path=/\r\nSet-Cookie: h=2; Path=/; HttpOnly\r\n".to_string(),
                    "<script>const x = new XMLHttpRequest(); x.open('GET', '/data', false); x.send(); document.title = x.responseText + '|' + document.cookie;</script>".to_string(),
                )
            };
            let reply = format!("HTTP/1.1 200 OK\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            let _ = stream.write_all(reply.as_bytes());
        }
    });
    origin
}

#[test]
fn a_session_page_s_scripts_use_the_session_s_cookies() {
    let origin = serve_session_page();
    let mut session = feather_viewer::BrowserSession::new("FeatherViewerTest/1.0").unwrap();
    let mut page = session.load(&format!("{origin}/")).unwrap();
    let script = page.script.as_mut().unwrap();
    let title = script.evaluate(&mut page.document, "document.title").text;
    // The request carried both cookies; script sees only the one that is
    // not HttpOnly.
    assert!(title.contains("s=1") && title.contains("h=2"), "{title}");
    assert!(title.ends_with("|s=1"), "{title}");
}

#[test]
fn what_script_draws_on_a_canvas_is_painted() {
    let dir = folder("canvas");
    let page_html = "<!doctype html><style>body { margin: 0 } canvas { display: block }
        #fit { width: 100px; height: 50px; object-fit: contain; background: rgb(0, 0, 255) }</style>
        <canvas id=c width=100 height=50></canvas><canvas id=fit width=10 height=10></canvas>
        <script>
          var x = c.getContext('2d');
          x.fillStyle = 'rgb(0, 128, 0)'; x.fillRect(0, 0, 50, 50);
          var f = fit.getContext('2d'); f.fillStyle = 'rgb(255, 0, 0)'; f.fillRect(0, 0, 10, 10);
        </script>";
    std::fs::write(dir.join("page.html"), page_html).unwrap();
    let address = address_of_file(&dir.join("page.html")).unwrap();
    let client = feather_net::Client::new("FeatherViewerTest/1.0").unwrap();
    let options = RenderOptions {
        width: 200,
        height: 200,
        scale: 1.0,
        ..RenderOptions::default()
    };
    let mut page = load_scripted(&client, &address, &Scripting::default()).unwrap();
    let script = page.script.as_mut().expect("scripts");
    assert!(script.errors().is_empty(), "{:?}", script.errors());
    let drawn = render(&page, &client, &options).unwrap();
    assert_eq!(color_at(&drawn, 25, 25), [0, 128, 0], "drawn by script");
    assert_eq!(color_at(&drawn, 75, 25), [255, 255, 255], "transparent where nothing was drawn");
    // `object-fit: contain`: a 50 by 50 square in the middle of the 100 by 50 box.
    assert_eq!(color_at(&drawn, 50, 75), [255, 0, 0], "the fitted bitmap");
    assert_eq!(color_at(&drawn, 10, 75), [0, 0, 255], "the box's background beside it");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn what_script_does_to_the_sheets_is_drawn() {
    let dir = folder("cssom");
    let page_html = "<!doctype html><style>body { margin: 0 } div { width: 50px; height: 50px; background: rgb(255, 0, 0) }</style>
        <style id=off>#b { background: rgb(255, 0, 0) !important }</style>
        <div id=a></div><div id=b></div><div id=c></div>
        <script>
          document.styleSheets[0].insertRule('#a { background: rgb(0, 128, 0) }', 1);
          document.getElementById('off').sheet.disabled = true;
          document.styleSheets[0].cssRules[2].style.background = 'rgb(0, 0, 255)';
          const s = new CSSStyleSheet(); s.replaceSync('#c { background: rgb(0, 0, 0) }');
          document.adoptedStyleSheets = [s];
        </script>";
    std::fs::write(dir.join("page.html"), page_html).unwrap();
    let address = address_of_file(&dir.join("page.html")).unwrap();
    let client = feather_net::Client::new("FeatherViewerTest/1.0").unwrap();
    let options = RenderOptions {
        width: 100,
        height: 200,
        scale: 1.0,
        ..RenderOptions::default()
    };
    let page = load_scripted(&client, &address, &Scripting::default()).unwrap();
    assert!(page.script.as_ref().expect("scripts").errors().is_empty());
    let drawn = render(&page, &client, &options).unwrap();
    assert_eq!(color_at(&drawn, 25, 25), [0, 128, 0], "an inserted rule");
    assert_eq!(color_at(&drawn, 25, 75), [0, 0, 255], "a rule script changed; a disabled sheet");
    assert_eq!(color_at(&drawn, 25, 125), [0, 0, 0], "an adopted sheet");
    let _ = std::fs::remove_dir_all(&dir);
}
