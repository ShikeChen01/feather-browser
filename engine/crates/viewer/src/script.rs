//! JavaScript in pages: the parser runs the page's scripts through
//! `feather-runtime`, and a page keeps its runtime so timers, animation
//! frames and DevTools' `Runtime.evaluate` go on running against it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use feather_dom::{Document, NodeId, atom};
use feather_net::Client;
use feather_forms::{FormState, FormSubmission};
use feather_runtime::{
    ConsoleMessage, DialogEvent, DialogPolicy, Evaluation, ExceptionEvent, InputOutcome, KeyInput,
    KeyModifiers, PointerInput, Runtime, RuntimeOptions, ScriptLoader,
};
use feather_url::Url;

use crate::images::ImageMetrics;
use crate::render::Rendered;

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

impl PageScriptLoader {
    fn fetch_raw(&mut self, address: &str) -> Result<Vec<u8>, String> {
        let url = Url::parse(address, None).map_err(|_| format!("not a valid address: {address}"))?;
        if self.client.is_none() {
            self.client = Some(Client::new(&self.user_agent).map_err(|e| e.to_string())?);
        }
        let Some(client) = self.client.as_ref() else {
            return Err("no network".into());
        };
        let resource = crate::resource::fetch_from(client, &self.page, &url)?;
        Ok(resource.body)
    }
}

impl ScriptLoader for PageScriptLoader {
    fn fetch(&mut self, address: &str) -> Result<String, String> {
        let bytes = self.fetch_raw(address)?;
        let body = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
        Ok(String::from_utf8_lossy(body).into_owned())
    }

    fn fetch_bytes(&mut self, address: &str) -> Option<Result<Vec<u8>, String>> {
        Some(self.fetch_raw(address))
    }
}

/// Shared image dimensions and font library fed from the latest [`Rendered`]
/// page into [`ScriptLayout`] so script geometry agrees with the painted page.
#[derive(Default)]
struct ScriptLayoutAssets {
    images: ImageMetrics,
    fonts: Option<Rc<feather_gfx::FontLibrary>>,
    version: u64,
}

/// A page's script state.
pub struct PageScript {
    runtime: Runtime,
    /// The document's mutation epoch, the form state epoch and the
    /// canvas and video epoch when the page was last drawn.
    drawn: (u64, u64, u64),
    layout_assets: Rc<RefCell<ScriptLayoutAssets>>,
}

impl PageScript {
    /// Parses `html` with scripting on: each script runs when the parser
    /// reaches its end tag; then the deferred scripts, `DOMContentLoaded`,
    /// `load`, and what is due within `settle`.
    pub(crate) fn parse(
        html: &str,
        url: &Url,
        scripting: &crate::Scripting,
        network: feather_runtime::Network,
    ) -> Option<(Document, PageScript)> {
        let loader = PageScriptLoader {
            user_agent: scripting.user_agent.clone(),
            page: url.clone(),
            client: None,
        };
        Self::parse_with_loader(html, url, scripting, network, Box::new(loader))
    }

    /// Like [`parse`](Self::parse), using a caller-supplied [`ScriptLoader`]
    /// (for example the sandboxed worker's broker IPC script loader).
    pub(crate) fn parse_with_loader(
        html: &str,
        url: &Url,
        scripting: &crate::Scripting,
        network: feather_runtime::Network,
        loader: Box<dyn ScriptLoader>,
    ) -> Option<(Document, PageScript)> {
        let options = RuntimeOptions {
            url: url.href().to_string(),
            user_agent: scripting.user_agent.clone(),
            viewport: scripting.viewport,
            task_time: SCRIPT_TIME,
            dialog_policy: scripting.dialog_policy.clone(),
            accept_language: scripting.accept_language.clone(),
            platform: scripting.platform.clone(),
            emulated_media: scripting.emulated_media,
            timezone_override: scripting.timezone_override.clone(),
            locale_override: scripting.locale_override.clone(),
            geolocation_override: scripting.geolocation_override,
            ..RuntimeOptions::default()
        };
        let layout_assets = Rc::new(RefCell::new(ScriptLayoutAssets::default()));
        let mut runtime = Runtime::new(options, Some(loader)).ok()?;
        runtime.set_layout(Box::new(ScriptLayout::with_assets(Rc::clone(&layout_assets))));
        // The window runs the animations it draws and gives their events.
        runtime.set_host_animations();
        runtime.set_network(network);
        let mut document = runtime.parse_document(html);
        runtime.finish_parsing(&mut document);
        let mut script = PageScript {
            runtime,
            drawn: (0, 0, 0),
            layout_assets,
        };
        script.settle(&mut document, scripting.settle);
        Some((document, script))
    }

    /// A runtime for a page parsed without one ([`needs_runtime`] said no):
    /// for DevTools' `Runtime.evaluate`, which runs script in any page,
    /// optionally wired to a [`feather_runtime::Network`] so scripts share
    /// the session's cookies, HTTP cache, and `localStorage`.
    pub(crate) fn attach_with_network(
        url: &Url,
        scripting: &crate::Scripting,
        forms: FormState,
        network: Option<feather_runtime::Network>,
    ) -> Option<PageScript> {
        let loader = PageScriptLoader {
            user_agent: scripting.user_agent.clone(),
            page: url.clone(),
            client: None,
        };
        Self::attach_with_loader(url, scripting, forms, Box::new(loader), network)
    }

    /// Like [`attach_with_network`](Self::attach_with_network), supplying a
    /// custom [`ScriptLoader`] and optional [`feather_runtime::Network`].
    pub(crate) fn attach_with_loader(
        url: &Url,
        scripting: &crate::Scripting,
        forms: FormState,
        loader: Box<dyn ScriptLoader>,
        network: Option<feather_runtime::Network>,
    ) -> Option<PageScript> {
        let options = RuntimeOptions {
            url: url.href().to_string(),
            user_agent: scripting.user_agent.clone(),
            viewport: scripting.viewport,
            task_time: SCRIPT_TIME,
            dialog_policy: scripting.dialog_policy.clone(),
            accept_language: scripting.accept_language.clone(),
            platform: scripting.platform.clone(),
            emulated_media: scripting.emulated_media,
            timezone_override: scripting.timezone_override.clone(),
            locale_override: scripting.locale_override.clone(),
            geolocation_override: scripting.geolocation_override,
            ..RuntimeOptions::default()
        };
        let layout_assets = Rc::new(RefCell::new(ScriptLayoutAssets::default()));
        let mut runtime = Runtime::attach(options, Some(loader), forms).ok()?;
        runtime.set_layout(Box::new(ScriptLayout::with_assets(Rc::clone(&layout_assets))));
        // The window runs the animations it draws and gives their events.
        runtime.set_host_animations();
        if let Some(net) = network {
            runtime.set_network(net);
        }
        Some(PageScript {
            runtime,
            drawn: (0, 0, 0),
            layout_assets,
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
        self.now(document) != self.drawn
    }

    fn now(&self, document: &Document) -> (u64, u64, u64) {
        (document.mutation_epoch(), self.runtime.state_epoch(), self.runtime.paint_epoch())
    }

    /// What the page's canvases and videos show now, for painting.
    pub fn bitmaps(&self) -> HashMap<NodeId, feather_runtime::CanvasFrame> {
        let (canvases, videos) = self.runtime.bitmap_nodes();
        let mut out = HashMap::new();
        for node in canvases {
            if let Some(frame) = self.runtime.canvas_frame(node) {
                out.insert(node, frame);
            }
        }
        for node in videos {
            if let Some(frame) = self.runtime.video_frame(node) {
                out.insert(node, frame);
            }
        }
        out
    }

    /// What script did to the page's sheets through the CSSOM.
    pub fn script_sheets(&mut self, document: &mut Document) -> Option<feather_runtime::ScriptSheets> {
        self.runtime.script_sheets(document)
    }

    /// Bumps whenever script changes a sheet through the CSSOM (0 while
    /// it never has).
    pub fn script_sheets_epoch(&self) -> u64 {
        self.runtime.script_sheets_epoch()
    }

    /// Dispatches the events the renderer's animation timeline made since
    /// the last call (`animationstart`, `transitionend`, ...).
    pub fn dispatch_animation_events(
        &mut self,
        document: &mut Document,
        events: Vec<feather_style::AnimationEvent>,
    ) {
        self.runtime.dispatch_animation_events(document, events);
    }

    /// The page went into the background or came back: hidden pages
    /// decode no video.
    pub fn set_hidden(&mut self, hidden: bool) {
        self.runtime.set_page_hidden(hidden);
    }

    /// The document's mutation epoch and the form state's epoch: what
    /// changes when the page may look different.
    pub fn epochs(&self, document: &Document) -> (u64, u64) {
        (document.mutation_epoch(), self.runtime.state_epoch())
    }

    pub fn mark_drawn(&mut self, document: &Document) {
        self.drawn = self.now(document);
    }

    /// Updates `navigator.userAgent`, `navigator.language`/`languages`, and
    /// `navigator.platform` dynamically on the live runtime.
    pub fn set_user_agent_override(
        &mut self,
        user_agent: String,
        accept_language: Option<String>,
        platform: Option<String>,
    ) {
        self.runtime
            .set_user_agent_override(user_agent, accept_language, platform);
    }

    /// Updates emulated CSS media type and media features (`matchMedia`, `getComputedStyle`).
    pub fn set_emulated_media(&mut self, media: feather_style::EmulatedMedia) {
        self.runtime.set_emulated_media(media);
    }

    /// Disables or re-enables page script execution (timers, animation frames, events).
    pub fn set_script_execution_disabled(&mut self, disabled: bool) {
        self.runtime.set_script_execution_disabled(disabled);
    }

    /// Overrides or clears the page's IANA time zone.
    pub fn set_timezone_override(&mut self, timezone_id: Option<String>) {
        self.runtime.set_timezone_override(timezone_id);
    }

    /// Overrides or clears the page's BCP 47 locale.
    pub fn set_locale_override(&mut self, locale: Option<String>) {
        self.runtime.set_locale_override(locale);
    }

    /// Overrides or clears `navigator.geolocation` coordinates.
    pub fn set_geolocation_override(&mut self, geo: Option<feather_runtime::GeolocationOverride>) {
        self.runtime.set_geolocation_override(geo);
    }

    /// Runs `source` as a script of the page.
    pub fn evaluate(&mut self, document: &mut Document, source: &str) -> Evaluation {
        self.runtime.evaluate(document, source)
    }

    /// Evaluates `source` with full CDP `Runtime.evaluate` options.
    pub fn evaluate_cdp(
        &mut self,
        document: &mut Document,
        source: &str,
        options: feather_runtime::CdpEvalOptions,
    ) -> Result<feather_runtime::CdpEvalOutcome, String> {
        self.runtime.evaluate_cdp(document, source, options)
    }

    /// Invokes `function_declaration` on a pinned RemoteObject (`object_id`) or `window`.
    pub fn call_function_on(
        &mut self,
        document: &mut Document,
        function_declaration: &str,
        object_id: Option<&str>,
        arguments: &[feather_runtime::CdpCallArgument],
        options: feather_runtime::CdpEvalOptions,
    ) -> Result<feather_runtime::CdpEvalOutcome, String> {
        self.runtime.call_function_on(
            document,
            function_declaration,
            object_id,
            arguments,
            options,
        )
    }

    /// Polls a pending `awaitPromise: true` evaluation handle.
    pub fn poll_cdp_promise(
        &mut self,
        document: &mut Document,
        pending_id: u64,
    ) -> Option<Result<(feather_runtime::CdpRemoteObject, Option<String>), String>> {
        self.runtime.poll_cdp_promise(document, pending_id)
    }

    /// Cancels a pending `awaitPromise: true` evaluation handle.
    pub fn cancel_cdp_promise(&mut self, pending_id: u64) {
        self.runtime.cancel_cdp_promise(pending_id);
    }

    /// Releases a pinned CDP RemoteObject handle.
    pub fn release_object(&mut self, object_id: &str) -> bool {
        self.runtime.release_object(object_id)
    }

    /// Releases all pinned CDP RemoteObjects belonging to `object_group`.
    pub fn release_object_group(&mut self, object_group: &str) {
        self.runtime.release_object_group(object_group);
    }

    /// Resolves a DOM `NodeId` to a pinned CDP `RemoteObject`.
    pub fn resolve_node_to_object(
        &mut self,
        document: &mut Document,
        node: NodeId,
        object_group: Option<String>,
    ) -> Result<feather_runtime::CdpRemoteObject, String> {
        self.runtime
            .resolve_node_to_object(document, node, object_group)
    }

    /// Returns the DOM `NodeId` backed by `object_id`, if it is a DOM node.
    pub fn object_to_node(&self, object_id: &str) -> Option<NodeId> {
        self.runtime.object_to_node(object_id)
    }

    /// Moves focus to `element` (`None`: blur), dispatching focus/blur events.
    pub fn focus(&mut self, document: &mut Document, element: Option<NodeId>) -> bool {
        self.runtime.focus(document, element)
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

    /// Updates how subsequent `window.alert`/`confirm`/`prompt` calls respond.
    pub fn set_dialog_policy(&mut self, policy: DialogPolicy) {
        self.runtime.set_dialog_policy(policy);
    }

    /// Modal dialogs triggered by page scripts since the last call.
    pub fn take_dialogs(&mut self) -> Vec<DialogEvent> {
        self.runtime.take_dialogs()
    }

    /// Structured uncaught JavaScript exceptions recorded since the last call.
    pub fn take_exceptions(&mut self) -> Vec<ExceptionEvent> {
        self.runtime.take_exceptions()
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

    /// Runs a full garbage collection pass on the page's JavaScript heap.
    pub fn collect_garbage(&mut self, document: &mut Document) {
        self.runtime.collect_garbage(document);
    }

    /// Drops the compiled scripts' re-parse state, for a page gone idle.
    pub fn release_compile_state(&self) {
        self.runtime.release_compile_state();
    }

    /// Supplies probed image sizes and the page's font library from `rendered`
    /// to [`ScriptLayout`] (and updates `<img>` natural dimensions) so
    /// `getBoundingClientRect`, `elementFromPoint`, and `DOM.getBoxModel`
    /// match what is painted.
    pub fn sync_rendered(&mut self, document: &Document, rendered: &Rendered) {
        let metrics = rendered.images.metrics();
        let fonts = rendered.fonts();
        {
            let mut assets = self.layout_assets.borrow_mut();
            let fonts_changed = assets
                .fonts
                .as_ref()
                .is_none_or(|prev| !Rc::ptr_eq(prev, &fonts));
            if assets.images != metrics || fonts_changed {
                assets.images = metrics;
                assets.fonts = Some(fonts);
                assets.version = assets.version.wrapping_add(1);
            }
        }
        for node in crate::elements(document) {
            if document.is_html_element(node, atom::IMG)
                && let Some(src) = document.attribute(node, atom::SRC)
                && let Some((w, h)) = rendered.images.intrinsic_size(src)
            {
                self.runtime.set_image_dimensions(node, w, h);
            }
        }
    }

    /// Drops retained font references from script layout (for background
    /// memory compaction) while keeping lightweight probed image dimensions.
    pub(crate) fn release_layout_fonts(&mut self) {
        let mut assets = self.layout_assets.borrow_mut();
        assets.fonts = None;
    }

    /// Advances the runtime's animation timeline to match a host frame tick.
    pub fn tick_animations(&mut self) -> bool {
        self.runtime.tick_animations()
    }

    /// Whether any script network request (`fetch`, `XHR`, WebSocket) is still
    /// in flight or has unread events.
    pub fn has_in_flight_net(&self) -> bool {
        self.runtime.has_in_flight_net()
    }

    /// The document's current address (including `pushState` / hash changes).
    pub fn url(&self) -> String {
        self.runtime.url()
    }

    /// A cross-document history traversal script asked for (`history.back()`,
    /// `history.forward()`, `history.go(delta)`), or `Some(0)` for reload.
    pub fn take_history_request(&mut self) -> Option<i32> {
        self.runtime.take_history_request()
    }

    /// Updates `history.length` reported to page scripts.
    pub fn set_history_length(&mut self, len: usize) {
        self.runtime.set_history_length(len);
    }

    /// Updates the runtime's viewport dimensions in CSS pixels.
    pub fn set_viewport(&mut self, viewport: (u32, u32)) {
        self.runtime.set_viewport(viewport);
    }

    /// Synchronizes a scroll position into the runtime without firing a
    /// `scroll` event.
    pub fn set_scroll_silent(&mut self, element: Option<NodeId>, position: (f64, f64)) {
        self.runtime.set_scroll_silent(element, position);
    }

    /// Element scroll positions changed by script since the last call.
    pub fn take_element_scroll_requests(&mut self) -> Vec<(NodeId, (f64, f64))> {
        self.runtime.take_element_scroll_requests()
    }

    /// Where script scrolled the page to since the last call.
    pub fn take_scroll_request(&mut self) -> Option<(f64, f64)> {
        self.runtime.take_scroll_request()
    }
}

/// The layout script reads geometry from (CSSOM View): the page laid out
/// with the styles the runtime computed, the probed image dimensions, and the
/// page's fonts, made only when script asks and again only after the page or
/// its assets changed.
#[derive(Default)]
pub struct ScriptLayout {
    fonts: Option<feather_gfx::FontLibrary>,
    page: Option<feather_layout::Page>,
    generation: u64,
    assets: Rc<RefCell<ScriptLayoutAssets>>,
    assets_version: u64,
}

impl ScriptLayout {
    pub fn new() -> ScriptLayout {
        ScriptLayout::default()
    }

    fn with_assets(assets: Rc<RefCell<ScriptLayoutAssets>>) -> ScriptLayout {
        ScriptLayout {
            fonts: None,
            page: None,
            generation: 0,
            assets,
            assets_version: 0,
        }
    }
}

impl feather_runtime::PageLayout for ScriptLayout {
    fn update(&mut self, document: &Document, styles: &feather_style::Styles, viewport: (u32, u32), generation: u64) {
        let assets = self.assets.borrow();
        if self.page.is_some()
            && self.generation == generation
            && self.assets_version == assets.version
        {
            return;
        }
        let fonts: &feather_gfx::FontLibrary = if let Some(shared) = assets.fonts.as_deref() {
            shared
        } else {
            if self.fonts.is_none() {
                self.fonts = feather_gfx::FontLibrary::new().ok();
            }
            let Some(local) = self.fonts.as_ref() else {
                return;
            };
            local
        };
        let input = feather_layout::Input {
            document,
            styles,
            viewport: (viewport.0 as f32, viewport.1 as f32),
            fonts,
            images: &assets.images,
            forms: None,
            focus: None,
            keep_text: false,
        };
        self.page = Some(feather_layout::layout(&input));
        self.generation = generation;
        self.assets_version = assets.version;
    }

    fn boxes(&self, node: feather_dom::NodeId) -> Vec<[f32; 4]> {
        self.page.as_ref().map_or_else(Vec::new, |p| {
            p.border_boxes(node).into_iter().map(|r| [r.x, r.y, r.width, r.height]).collect()
        })
    }

    fn element_at(
        &self,
        x: f32,
        y: f32,
        scroll: (f32, f32),
        scrolls: &[(feather_dom::NodeId, (f32, f32))],
    ) -> Option<feather_dom::NodeId> {
        self.page.as_ref()?.hit_test_with_scrolls(x, y, scroll, scrolls)
    }

    fn page_size(&self) -> (f32, f32) {
        self.page.as_ref().map_or((0.0, 0.0), feather_layout::Page::size)
    }

    fn scroll_area(&self, node: feather_dom::NodeId) -> Option<([f32; 4], (f32, f32))> {
        self.page
            .as_ref()?
            .scroll_containers()
            .iter()
            .find(|c| c.node == node)
            .map(|c| (c.viewport, c.content_size))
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
