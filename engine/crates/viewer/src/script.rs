//! JavaScript in pages: the parser runs the page's scripts through
//! `feather-runtime`, and a page keeps its runtime so timers, animation
//! frames and DevTools' `Runtime.evaluate` go on running against it.

use std::time::{Duration, Instant};

use feather_dom::Document;
use feather_net::Client;
use feather_forms::{FormState, FormSubmission};
use feather_runtime::{
    ConsoleMessage, Evaluation, InputOutcome, KeyInput, KeyModifiers, PointerInput, Runtime,
    RuntimeOptions, ScriptLoader,
};
use feather_url::Url;

/// How long [`load`](crate::load_scripted) lets a page's timers run before
/// the page is drawn: a timer due within this time has run.
pub const SETTLE_TIME: Duration = Duration::from_millis(250);

/// The longest one script, task or callback of a page may run.
pub const SCRIPT_TIME: Duration = Duration::from_secs(2);

/// Whether the page text can run script at all: a `<script>` element, an
/// event handler content attribute (`onclick=` and the like) or a
/// `javascript:` address. A page with none gets no runtime: its realm and
/// platform objects cost about a megabyte that nothing would use.
/// It may say yes for text that only looks like those (an `on...=` in
/// prose); that costs the runtime, never a missed script.
pub(crate) fn needs_runtime(html: &str) -> bool {
    let bytes = html.as_bytes();
    let starts = |at: usize, word: &[u8]| {
        bytes
            .get(at..at + word.len())
            .is_some_and(|got| got.eq_ignore_ascii_case(word))
    };
    for (at, &byte) in bytes.iter().enumerate() {
        match byte {
            b'<' if starts(at + 1, b"script") => return true,
            b':' if at >= 10 && starts(at - 10, b"javascript") => return true,
            b'o' | b'O' if at > 0 && starts(at, b"on") => {
                let before = bytes[at - 1];
                if !(before.is_ascii_whitespace() || matches!(before, b'/' | b'"' | b'\'')) {
                    continue;
                }
                let mut end = at + 2;
                while bytes.get(end).is_some_and(u8::is_ascii_alphabetic) {
                    end += 1;
                }
                if end == at + 2 {
                    continue;
                }
                while bytes.get(end).is_some_and(u8::is_ascii_whitespace) {
                    end += 1;
                }
                if bytes.get(end) == Some(&b'=') {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// Fetches external scripts over a connection pool of its own, made when
/// the first one is asked for.
struct PageScriptLoader {
    user_agent: String,
    page: Url,
    client: Option<Client>,
}

impl ScriptLoader for PageScriptLoader {
    fn fetch(&mut self, address: &str) -> Result<String, String> {
        let url = Url::parse(address, None).map_err(|_| format!("not a valid address: {address}"))?;
        if self.client.is_none() {
            self.client = Some(Client::new(&self.user_agent).map_err(|e| e.to_string())?);
        }
        let Some(client) = self.client.as_ref() else {
            return Err("no network".into());
        };
        let resource = crate::resource::fetch_from(client, &self.page, &url)?;
        let body = resource.body.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&resource.body);
        Ok(String::from_utf8_lossy(body).into_owned())
    }
}

/// A page's script state.
pub struct PageScript {
    runtime: Runtime,
    /// The document's mutation epoch and the form state epoch when the
    /// page was last drawn.
    drawn: (u64, u64),
}

impl PageScript {
    /// Parses `html` with scripting on: each script runs when the parser
    /// reaches its end tag; then the deferred scripts, `DOMContentLoaded`,
    /// `load`, and what is due within `settle`.
    pub(crate) fn parse(
        html: &str,
        url: &Url,
        user_agent: &str,
        viewport: (u32, u32),
        settle: Duration,
    ) -> Option<(Document, PageScript)> {
        let options = RuntimeOptions {
            url: url.href().to_string(),
            user_agent: user_agent.to_string(),
            viewport,
            task_time: SCRIPT_TIME,
            ..RuntimeOptions::default()
        };
        let loader = PageScriptLoader {
            user_agent: user_agent.to_string(),
            page: url.clone(),
            client: None,
        };
        let mut runtime = Runtime::new(options, Some(Box::new(loader))).ok()?;
        let mut document = runtime.parse_document(html);
        runtime.finish_parsing(&mut document);
        let mut script = PageScript {
            runtime,
            drawn: (0, 0),
        };
        script.settle(&mut document, settle);
        Some((document, script))
    }

    /// A runtime for a page parsed without one ([`needs_runtime`] said no):
    /// for DevTools' `Runtime.evaluate`, which runs script in any page.
    pub(crate) fn attach(
        url: &Url,
        scripting: &crate::Scripting,
        forms: FormState,
    ) -> Option<PageScript> {
        let options = RuntimeOptions {
            url: url.href().to_string(),
            user_agent: scripting.user_agent.clone(),
            viewport: scripting.viewport,
            task_time: SCRIPT_TIME,
            ..RuntimeOptions::default()
        };
        let loader = PageScriptLoader {
            user_agent: scripting.user_agent.clone(),
            page: url.clone(),
            client: None,
        };
        let runtime = Runtime::attach(options, Some(Box::new(loader)), forms).ok()?;
        Some(PageScript {
            runtime,
            drawn: (0, 0),
        })
    }

    /// Runs the page's tasks, timers and animation frames that come due
    /// within `time`.
    pub fn settle(&mut self, document: &mut Document, time: Duration) {
        let started = Instant::now();
        loop {
            self.runtime.run_until_idle(document, time);
            if self.runtime.wants_animation_frame() {
                self.runtime.run_animation_frame(document);
            }
            let left = time.saturating_sub(started.elapsed());
            if left.is_zero() {
                break;
            }
            match self.runtime.next_wakeup_ms() {
                Some(0) => {}
                Some(ms) if Duration::from_millis(ms) <= left => {
                    std::thread::sleep(Duration::from_millis(ms));
                }
                _ => break,
            }
        }
    }

    /// Runs what is due now (and one animation frame if `frame` and script
    /// asked for one). Returns whether the page changed since it was last
    /// drawn.
    pub fn run_due(&mut self, document: &mut Document, frame: bool) -> bool {
        self.runtime.run_until_idle(document, Duration::from_millis(50));
        if frame && self.runtime.wants_animation_frame() {
            self.runtime.run_animation_frame(document);
        }
        self.changed(document)
    }

    /// How long until script has something to do (`None`: nothing is
    /// pending). An animation frame asked for is due at the next frame.
    pub fn wakeup(&self) -> Option<Duration> {
        let timer = self.runtime.next_wakeup_ms().map(Duration::from_millis);
        let frame = self.runtime.wants_animation_frame().then_some(Duration::from_millis(16));
        match (timer, frame) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Whether the document or form state changed since [`mark_drawn`](Self::mark_drawn).
    pub fn changed(&self, document: &Document) -> bool {
        (document.mutation_epoch(), self.runtime.state_epoch()) != self.drawn
    }

    /// The document's mutation epoch and the form state's epoch: what
    /// changes when the page may look different.
    pub fn epochs(&self, document: &Document) -> (u64, u64) {
        (document.mutation_epoch(), self.runtime.state_epoch())
    }

    pub fn mark_drawn(&mut self, document: &Document) {
        self.drawn = (document.mutation_epoch(), self.runtime.state_epoch());
    }

    /// Runs `source` as a script of the page.
    pub fn evaluate(&mut self, document: &mut Document, source: &str) -> Evaluation {
        self.runtime.evaluate(document, source)
    }

    /// A trusted `click` at `node` with its activation behavior (a link
    /// followed, a checkbox ticked), as a keyboard press makes it.
    pub fn click(&mut self, document: &mut Document, node: feather_dom::NodeId) {
        self.runtime.click(document, node);
    }

    /// The pointer moved: boundary events, `pointermove`, `mousemove`.
    pub fn pointer_move(&mut self, document: &mut Document, pointer: &PointerInput) -> InputOutcome {
        self.runtime.pointer_move(document, pointer)
    }

    /// A button went down: `pointerdown`, `mousedown`, focus.
    pub fn pointer_down(&mut self, document: &mut Document, pointer: &PointerInput) -> InputOutcome {
        self.runtime.pointer_down(document, pointer)
    }

    /// A button came up: `pointerup`, `mouseup`, and the click events
    /// with their default actions.
    pub fn pointer_up(&mut self, document: &mut Document, pointer: &PointerInput) -> InputOutcome {
        self.runtime.pointer_up(document, pointer)
    }

    /// The wheel turned by `delta` CSS pixels: `wheel`. `prevented`: do
    /// not scroll.
    pub fn wheel(&mut self, document: &mut Document, pointer: &PointerInput, delta: (f64, f64)) -> InputOutcome {
        self.runtime.wheel(document, pointer, delta, 0)
    }

    /// A key went down: `keydown` and its default action.
    pub fn key_down(&mut self, document: &mut Document, key: &KeyInput) -> InputOutcome {
        self.runtime.key_down(document, key)
    }

    /// A key came up: `keyup`.
    pub fn key_up(&mut self, document: &mut Document, key: &KeyInput) -> InputOutcome {
        self.runtime.key_up(document, key)
    }

    /// Characters typed: `keypress`, `beforeinput`, the edit, `input`.
    pub fn text_input(&mut self, document: &mut Document, text: &str, modifiers: KeyModifiers) -> InputOutcome {
        self.runtime.text_input(document, text, modifiers)
    }

    /// The viewport (`element` `None`) or an element was scrolled to
    /// `position` (CSS pixels): `scroll` follows in a task.
    pub fn scrolled(&mut self, element: Option<feather_dom::NodeId>, position: (f64, f64)) {
        self.runtime.scrolled(element, position);
    }

    /// What was typed, ticked and chosen, and focus, as the page's
    /// scripts and the user left it.
    pub fn forms(&self) -> &FormState {
        self.runtime.forms()
    }

    /// A form the page submitted, to send.
    pub fn take_submission(&mut self) -> Option<FormSubmission> {
        self.runtime.take_submission()
    }

    /// What the page wrote to the console since the last call.
    pub fn take_console(&mut self) -> Vec<ConsoleMessage> {
        self.runtime.take_console()
    }

    /// Uncaught script errors, in order.
    pub fn errors(&self) -> &[String] {
        self.runtime.errors()
    }

    /// Where script asked to go (`location.href = ...`), if it did.
    pub fn take_navigation_request(&mut self) -> Option<String> {
        self.runtime.take_navigation_request()
    }

    pub fn stats(&self) -> feather_runtime::RuntimeStats {
        self.runtime.stats()
    }
}

#[cfg(test)]
mod tests {
    use super::needs_runtime;

    #[test]
    fn only_text_that_can_run_script_gets_a_runtime() {
        for page in [
            "<p>hi<script>x()</script>",
            "<P>hi<SCRIPT SRC=a.js></SCRIPT>",
            "<body onload=\"go()\">",
            "<button\tONCLICK = go()>",
            "<a href='JavaScript:go()'>",
            "<svg><script href=a.js /></svg>",
            "<div/onmouseover=go()>",
        ] {
            assert!(needs_runtime(page), "{page}");
        }
        for page in [
            "",
            "<!DOCTYPE html><title>blank</title>",
            "<p>a description of scripts, on and off</p>",
            "<p class=\"one\" data-on=\"x\">",
            "<a href=\"https://example.com/?only=1\">",
            "<noscript>no</noscript>",
            "<p>javascript</p>",
            "on=",
        ] {
            assert!(!needs_runtime(page), "{page}");
        }
    }
}
