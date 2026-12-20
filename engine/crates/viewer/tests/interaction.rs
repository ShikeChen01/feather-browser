//! A page somebody is using, without a window: hover and press restyle the
//! page only when a selector cares, clicks focus fields and tick boxes,
//! typing edits text, Tab moves focus, and forms are sent with `GET` and
//! `POST` through the session's fetcher to a server on this machine.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use feather_dom::{Document, NodeId};
use feather_viewer::{
    Action, BrowserSession, Hit, Interaction, Key, Modifiers, Page, Pointer, PointerKind,
    RenderCache, RenderOptions, Rendered, hit_at, key,
};

/// A request the server saw: method, path with query, media type, body.
#[derive(Clone, Debug)]
struct Seen {
    method: String,
    path: String,
    content_type: String,
    body: Vec<u8>,
}

struct Server {
    origin: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

fn serve(mut stream: TcpStream, pages: &[(&str, String)], seen: &Mutex<Vec<Seen>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let head_end = loop {
        if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
        }
        if raw.len() > 1 << 20 {
            return;
        }
    };
    let head = String::from_utf8_lossy(&raw[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or("").split_ascii_whitespace();
    let method = first.next().unwrap_or("").to_owned();
    let path = first.next().unwrap_or("/").to_owned();
    let mut length = 0usize;
    let mut content_type = String::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            match name.trim().to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().unwrap_or(0),
                "content-type" => content_type = value.trim().to_owned(),
                _ => {}
            }
        }
    }
    let mut body = raw[head_end..].to_vec();
    while body.len() < length {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => body.extend_from_slice(&buf[..n]),
        }
    }
    seen.lock().unwrap().push(Seen {
        method,
        path: path.clone(),
        content_type,
        body,
    });
    let route = path.split('?').next().unwrap_or("");
    let reply = pages
        .iter()
        .find(|(name, _)| *name == route)
        .map(|(_, html)| html.clone());
    let (status, body) = match reply {
        Some(html) => ("200 OK", html),
        None => (
            "404 Not Found",
            "<!doctype html><title>missing</title>".to_owned(),
        ),
    };
    let reply = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\n\
         Cache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(reply.as_bytes());
}

impl Server {
    fn start(pages: Vec<(&'static str, String)>) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        let pages = Arc::new(pages);
        // The accepting thread ends with the test process.
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let log = Arc::clone(&log);
                let pages = Arc::clone(&pages);
                thread::spawn(move || serve(stream, &pages, &log));
            }
        });
        Server { origin, seen }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.origin)
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

const OPTIONS: RenderOptions = RenderOptions {
    width: 400,
    height: 300,
    scale: 1.0,
    media: feather_viewer::EmulatedMedia::DEFAULT,
};

/// A page being used: the session, the page, what is drawn.
struct Tab {
    session: BrowserSession,
    page: Page,
    drawn: Rendered,
    cache: RenderCache,
    state: Interaction,
}

impl Tab {
    fn open(url: &str) -> Tab {
        let mut session = BrowserSession::new("FeatherInteractionTest/1.0").unwrap();
        let page = session.navigate(url).unwrap();
        let mut cache = RenderCache::new();
        let state = Interaction::for_page(&page);
        let drawn = session
            .render_interactive(&page, &OPTIONS, &mut cache, &state, None)
            .unwrap();
        Tab {
            session,
            page,
            drawn,
            cache,
            state,
        }
    }

    fn doc(&self) -> &Document {
        &self.page.document
    }

    fn node(&self, selector: &str) -> NodeId {
        feather_style::query_selector(self.doc(), self.doc().root(), selector)
            .unwrap()
            .unwrap_or_else(|| panic!("nothing matches {selector}"))
    }

    fn center(&self, selector: &str) -> (f32, f32) {
        let rect = self.drawn.layout.border_box(self.node(selector)).unwrap();
        (rect.x + rect.width / 2.0, rect.y + rect.height / 2.0)
    }

    fn hit(&self, (x, y): (f32, f32)) -> Hit {
        hit_at(self.doc(), &self.drawn.layout, x, y, (0.0, 0.0), &[])
    }

    /// Brings the picture up to date; true if it was drawn again.
    fn refresh(&mut self, outcome: &feather_viewer::Outcome) -> bool {
        self.session
            .refresh(
                &self.page,
                &mut self.drawn,
                &OPTIONS,
                &mut self.cache,
                &self.state,
                outcome.changes,
            )
            .unwrap()
    }

    /// A pointer at `point`, through the page's scripts (sessions load
    /// pages with scripting on), as the window and DevTools send it.
    fn pointer(&self, point: (f32, f32)) -> Pointer {
        Pointer {
            hit: self.hit(point),
            x: point.0,
            y: point.1,
            ..Pointer::default()
        }
    }

    fn move_to(&mut self, point: (f32, f32)) -> feather_viewer::Outcome {
        let pointer = self.pointer(point);
        self.state.pointer(&mut self.page, PointerKind::Move, &pointer)
    }

    fn click(&mut self, selector: &str) -> Action {
        let pointer = self.pointer(self.center(selector));
        let down = self.state.pointer(&mut self.page, PointerKind::Down, &pointer);
        self.refresh(&down);
        let up = self.state.pointer(&mut self.page, PointerKind::Up, &pointer);
        self.refresh(&up);
        up.action
    }

    fn type_text(&mut self, text: &str) {
        let outcome = self.state.typed(&mut self.page, text, Modifiers::default());
        assert!(outcome.changes.forms, "typing {text:?} changed nothing");
        assert!(self.refresh(&outcome));
    }

    fn key(&mut self, vk: u32, mods: Modifiers) -> Action {
        let input = Key {
            vk,
            modifiers: mods,
            ..Key::default()
        };
        let (outcome, _) = self.state.key(&mut self.page, &input);
        self.refresh(&outcome);
        let up = self.state.key_up(&mut self.page, &input);
        self.refresh(&up);
        if up.action != Action::None {
            return up.action;
        }
        outcome.action
    }

    fn pixel(&self, (x, y): (f32, f32)) -> [u8; 3] {
        let pixels = self.drawn.surface.read_pixels().unwrap();
        let at = ((y as u32 * self.drawn.surface.width() + x as u32) * 4) as usize;
        [pixels[at], pixels[at + 1], pixels[at + 2]]
    }

    fn value(&self, selector: &str) -> String {
        self.state.forms.value(self.doc(), self.node(selector))
    }
}

const FORM: &str = "<!doctype html><title>form</title>\
    <style>body { margin: 0 } input, select, textarea { display: block; margin: 4px }</style>\
    <form action=/result method=get>\
      <input id=q name=q>\
      <textarea id=t name=t></textarea>\
      <label id=lab style='display: block'><input id=c type=checkbox name=c value=yes        style='display: inline-block'> tick</label>\
      <input id=r1 type=radio name=r value=one checked><input id=r2 type=radio name=r value=two>\
      <select id=s name=s><option>a<option>b<option disabled>x<option>c</select>\
      <input id=go type=submit name=go value=Send>\
    </form>";

fn form_server() -> Server {
    Server::start(vec![
        ("/form", FORM.to_owned()),
        ("/post", FORM.replace("method=get", "method=post")),
        (
            "/result",
            "<!doctype html><title>result</title><p>thanks".to_owned(),
        ),
        (
            "/hover",
            "<!doctype html><style>body { margin: 0 } a { display: block; height: 50px;\
             background: rgb(0, 0, 255) } a:hover { background: rgb(255, 0, 0) }</style>\
             <a id=a href=/result>link</a><p id=p style='height: 50px'>plain</p>"
                .to_owned(),
        ),
        (
            "/plain",
            "<!doctype html><style>body { margin: 0 } div { height: 50px;\
             background: rgb(0, 0, 255) }</style><div id=d>no hover rules</div>"
                .to_owned(),
        ),
    ])
}

#[test]
fn hover_restyles_only_when_a_selector_cares() {
    let server = form_server();
    let mut tab = Tab::open(&server.url("/hover"));
    let link = tab.center("#a");
    let plain = tab.center("#p");
    assert_eq!(tab.pixel(link), [0, 0, 255]);
    let over = tab.move_to(link);
    assert!(over.changes.hover);
    assert!(tab.refresh(&over), "a:hover applies: drawn again");
    assert_eq!(tab.pixel(link), [255, 0, 0]);
    // Moving within the link changes nothing.
    let again = tab.move_to((link.0 + 5.0, link.1));
    assert!(!again.changes.any());
    // Onto the paragraph: the styles differ again (the link loses :hover).
    let off = tab.move_to(plain);
    assert!(off.changes.hover);
    assert!(tab.refresh(&off));
    assert_eq!(tab.pixel(link), [0, 0, 255]);
    // From the paragraph to the body margin: :hover is asked about, but no
    // style changes, so there is no new layout.
    let body = tab.move_to((200.0, 280.0));
    assert!(body.changes.hover);
    assert!(!tab.refresh(&body), "same styles: not laid out again");

    // A page whose styles never ask about :hover is not even restyled.
    let mut tab = Tab::open(&server.url("/plain"));
    assert!(!tab.drawn.styles.state_dependencies().hover);
    let d = tab.center("#d");
    let over = tab.move_to(d);
    assert!(over.changes.hover);
    assert!(!tab.refresh(&over));
}

#[test]
fn clicking_a_link_navigates_on_release() {
    let server = form_server();
    let mut tab = Tab::open(&server.url("/hover"));
    match tab.click("#a") {
        Action::Navigate(url) => assert_eq!(url.href(), server.url("/result")),
        other => panic!("expected a navigation, got {other:?}"),
    }
    // Pressed on the link, released on the paragraph: no click.
    let hit = tab.hit(tab.center("#a"));
    let down = tab.state.pointer_down(&tab.page.document, hit);
    tab.refresh(&down);
    let hit = tab.hit(tab.center("#p"));
    let up = tab.state.pointer_up(&tab.page, hit);
    assert_eq!(up.action, Action::None);
}

#[test]
fn typing_ticking_choosing_and_tab_order() {
    let server = form_server();
    let mut tab = Tab::open(&server.url("/form"));
    let before = tab.drawn.surface.read_pixels().unwrap();

    // Click into the field and type.
    assert_eq!(tab.click("#q"), Action::None);
    assert_eq!(tab.state.focused(), Some(tab.node("#q")));
    tab.type_text("hello wörld");
    assert_eq!(tab.value("#q"), "hello wörld");
    tab.key(key::BACKSPACE, Modifiers::default());
    tab.key(key::LEFT, Modifiers::default());
    tab.type_text("X");
    assert_eq!(tab.value("#q"), "hello wörXl");
    // Control characters are not text.
    let outcome = tab.state.text(&tab.page.document, "\u{8}\u{1}");
    assert!(!outcome.changes.forms);
    let after = tab.drawn.surface.read_pixels().unwrap();
    assert_ne!(before, after, "the typed text and focus ring are drawn");

    // Tab to the textarea; Enter there is a new line.
    tab.key(key::TAB, Modifiers::default());
    assert_eq!(tab.state.focused(), Some(tab.node("#t")));
    assert!(tab.state.focus_visible);
    tab.type_text("one");
    assert_eq!(tab.key(key::ENTER, Modifiers::default()), Action::None);
    tab.type_text("two");
    assert_eq!(tab.value("#t"), "one\ntwo");
    // Shift+Tab goes back.
    tab.key(
        key::TAB,
        Modifiers {
            shift: true,
            ..Modifiers::default()
        },
    );
    assert_eq!(tab.state.focused(), Some(tab.node("#q")));

    // The label ticks its checkbox; a second click unticks it.
    let c = tab.node("#c");
    tab.click("#lab");
    assert!(tab.state.forms.is_checked(tab.doc(), c));
    tab.click("#c");
    assert!(!tab.state.forms.is_checked(tab.doc(), c));
    // Space on the focused checkbox ticks it again.
    assert_eq!(tab.state.focused(), Some(c));
    tab.key(key::SPACE, Modifiers::default());
    assert!(tab.state.forms.is_checked(tab.doc(), c));

    // Radio buttons are exclusive.
    tab.click("#r2");
    assert!(tab.state.forms.is_checked(tab.doc(), tab.node("#r2")));
    assert!(!tab.state.forms.is_checked(tab.doc(), tab.node("#r1")));

    // A drop-down goes to the next option on a click, skipping disabled ones.
    let s = tab.node("#s");
    tab.click("#s");
    assert_eq!(
        tab.state.forms.selected_option_indices(tab.doc(), s),
        vec![1]
    );
    tab.key(key::DOWN, Modifiers::default());
    assert_eq!(
        tab.state.forms.selected_option_indices(tab.doc(), s),
        vec![3]
    );
    tab.key(key::UP, Modifiers::default());
    assert_eq!(
        tab.state.forms.selected_option_indices(tab.doc(), s),
        vec![1]
    );

    // Escape lets go of focus.
    tab.key(key::ESCAPE, Modifiers::default());
    assert_eq!(tab.state.focused(), None);
}

#[test]
fn forms_are_sent_with_get_and_post() {
    let server = form_server();
    let mut tab = Tab::open(&server.url("/form"));
    tab.click("#q");
    tab.type_text("a b&c");
    tab.click("#c");
    let Action::Submit(submission) = tab.click("#go") else {
        panic!("the submit button sends the form");
    };
    let result = tab.session.submit(&submission).unwrap();
    assert_eq!(
        feather_viewer::title(&result.document).as_deref(),
        Some("result")
    );
    let seen = server.seen();
    let last = seen.last().unwrap();
    assert_eq!(last.method, "GET");
    assert_eq!(
        last.path, "/result?q=a+b%26c&t=&c=yes&r=one&s=a&go=Send",
        "{seen:?}"
    );
    assert_eq!(tab.session.current_url(), Some(result.url.href()));

    // Enter in the field submits too (implicitly, with the submit button).
    let mut tab = Tab::open(&server.url("/post"));
    tab.click("#q");
    tab.type_text("posted");
    let Action::Submit(submission) = tab.key(key::ENTER, Modifiers::default()) else {
        panic!("Enter in a text field sends its form");
    };
    let result = tab.session.submit(&submission).unwrap();
    assert_eq!(
        feather_viewer::title(&result.document).as_deref(),
        Some("result")
    );
    let seen = server.seen();
    let last = seen.last().unwrap();
    assert_eq!(last.method, "POST");
    assert_eq!(last.path, "/result");
    assert_eq!(last.content_type, "application/x-www-form-urlencoded");
    assert_eq!(
        String::from_utf8_lossy(&last.body),
        "q=posted&t=&r=one&s=a&go=Send"
    );
}

#[test]
fn invalid_forms_are_not_sent() {
    let server = Server::start(vec![(
        "/req",
        "<!doctype html><form action=/result><input id=q name=q required>\
         <input id=go type=submit></form>"
            .to_owned(),
    )]);
    let mut tab = Tab::open(&server.url("/req"));
    let requests = server.seen().len();
    assert_eq!(tab.click("#go"), Action::None);
    // The empty required field takes focus, and nothing was fetched.
    assert_eq!(tab.state.focused(), Some(tab.node("#q")));
    assert_eq!(server.seen().len(), requests);
}
