//! `Window` and its members: timers, `queueMicrotask`, animation frames,
//! `console`, `location`, `navigator`, `history`, `screen`, `performance`,
//! storage, and the event handler attributes.

use feather_js::{Args, Cx, JsResult, NativeSpec, ObjRef, Thrown, Value};
use feather_webcore::{RafId, TaskSource, TimerId};

use crate::binding::{op, Iface, Interface, host, host_opt, proto_of, ro, rw};
use crate::event::{TargetKey, define_handlers};
use crate::host::{Callback, Task, TAG_PLAIN, word};
use crate::util::arg_string;
use crate::ConsoleLevel;

/// The `GlobalEventHandlers` on elements, documents and the window.
pub(crate) const GLOBAL_HANDLERS: &[&str] = &[
    "abort", "auxclick", "beforeinput", "beforetoggle", "blur", "cancel", "canplay",
    "canplaythrough", "change", "click", "close", "contextlost", "contextmenu", "contextrestored",
    "copy", "cuechange", "cut", "dblclick", "drag", "dragend", "dragenter", "dragleave",
    "dragover", "dragstart", "drop", "durationchange", "emptied", "ended", "error", "focus",
    "focusin", "focusout", "formdata", "input", "invalid", "keydown", "keypress", "keyup", "load",
    "loadeddata", "loadedmetadata", "loadstart", "mousedown", "mouseenter", "mouseleave",
    "mousemove", "mouseout", "mouseover", "mouseup", "paste", "pause", "play", "playing",
    "progress", "ratechange", "reset", "resize", "scroll", "scrollend", "securitypolicyviolation",
    "seeked", "seeking", "select", "selectionchange", "selectstart", "slotchange", "stalled",
    "submit", "suspend", "timeupdate", "toggle", "volumechange", "waiting", "wheel",
    "animationstart", "animationiteration", "animationend", "animationcancel", "transitionrun",
    "transitionstart", "transitionend", "transitioncancel", "pointerover", "pointerenter",
    "pointerdown", "pointermove", "pointerup", "pointercancel", "pointerout", "pointerleave",
    "gotpointercapture", "lostpointercapture", "touchstart", "touchend", "touchmove",
    "touchcancel",
];

/// `WindowEventHandlers`.
pub(crate) const WINDOW_HANDLERS: &[&str] = &[
    "afterprint", "beforeprint", "beforeunload", "hashchange", "languagechange", "message",
    "messageerror", "offline", "online", "pagehide", "pagereveal", "pageshow", "pageswap",
    "popstate", "rejectionhandled", "storage", "unhandledrejection", "unload",
];

/// Whether `on<kind>` of a body or frameset element is the window's.
pub(crate) fn forwards_to_window(kind: &str) -> bool {
    WINDOW_HANDLERS.contains(&kind) || matches!(kind, "blur" | "error" | "focus" | "load" | "resize" | "scroll")
}

/// The target whose handler `on<kind>` of `key` sets: the window for the
/// window handlers of the body.
pub(crate) fn handler_target(cx: &mut Cx<'_>, key: TargetKey, kind: &str) -> TargetKey {
    match host_opt(cx) {
        Some(h) => handler_target_doc(h, key, kind),
        None => key,
    }
}

/// [`handler_target`] given the host state.
pub(crate) fn handler_target_doc(h: &crate::host::HostState, key: TargetKey, kind: &str) -> TargetKey {
    if let TargetKey::Node(node) = key
        && forwards_to_window(kind)
        && (h.doc.is_html_element(node, feather_dom::atom::BODY)
            || h.doc.is_html_element(node, feather_dom::atom::FRAMESET))
    {
        let doc = h.node_document(node);
        return h.window_key_of_doc(doc).unwrap_or(key);
    }
    key
}

pub(crate) fn this_window(cx: &mut Cx<'_>, this: Value) -> JsResult<()> {
    let window = host!(cx).realm.window;
    if this.is_nullish() || this == window {
        Ok(())
    } else {
        Err(cx.type_error("Illegal invocation"))
    }
}

// ----- timers -----

fn add_timer(cx: &mut Cx<'_>, args: &Args, repeat: bool) -> JsResult<Value> {
    let handler = args.get(cx, 0);
    let handler = if cx.is_callable(handler) {
        handler
    } else {
        let text = cx.to_rust_string(handler)?;
        cx.string(&text)
    };
    let delay = args.get(cx, 1);
    let delay = cx.to_number(delay)?;
    let delay = if delay.is_finite() && delay > 0.0 { delay.min(2_147_483_647.0) as u64 } else { 0 };
    let extra = if args.len() > 2 { args.rest(cx, 2) } else { Vec::new() };
    let h = host!(cx);
    if h.callbacks.len() - h.callback_free.len() > 100_000 {
        return Err(cx.range_error("too many timers"));
    }
    let slot = h.add_callback(Callback {
        function: handler,
        args: extra,
        repeat,
        id: 0,
    });
    let now = h.now_ms() as u64;
    let id = if repeat {
        h.event_loop.set_interval(now, delay, Task::Timer(slot))
    } else {
        h.event_loop.set_timeout(now, delay, Task::Timer(slot))
    };
    if let Some(Some(c)) = h.callbacks.get_mut(slot as usize) {
        c.id = id.get();
    }
    h.timers.insert(id.get(), slot);
    Ok(Value::from_u32(id.get()))
}

fn set_timeout(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    add_timer(cx, &args, false)
}

fn set_interval(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    add_timer(cx, &args, true)
}

fn clear_timer(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    let id = cx.to_uint32(args.get(cx, 0))?;
    let h = host!(cx);
    if let Some(slot) = h.timers.remove(&id) {
        if let Some(t) = TimerId::new(id) {
            h.event_loop.clear_timer(t);
        }
        h.free_callback(slot);
    }
    Ok(Value::UNDEFINED)
}

fn queue_microtask(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    let callback = args.get(cx, 0);
    if !cx.is_callable(callback) {
        return Err(cx.type_error("Failed to execute 'queueMicrotask' on 'Window': parameter 1 is not of type 'Function'."));
    }
    cx.enqueue_microtask(callback, &[])?;
    Ok(Value::UNDEFINED)
}

fn request_animation_frame(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    let callback = args.get(cx, 0);
    if !cx.is_callable(callback) {
        return Err(cx.type_error("Failed to execute 'requestAnimationFrame' on 'Window': The callback provided as parameter 1 is not a function."));
    }
    let h = host!(cx);
    let slot = h.add_callback(Callback {
        function: callback,
        args: Vec::new(),
        repeat: false,
        id: 0,
    });
    let id = h.event_loop.request_animation_frame(Task::Frame(slot));
    if let Some(Some(c)) = h.callbacks.get_mut(slot as usize) {
        c.id = id.get();
    }
    h.frames.insert(id.get(), slot);
    Ok(Value::from_u32(id.get()))
}

fn cancel_animation_frame(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    let id = cx.to_uint32(args.get(cx, 0))?;
    let h = host!(cx);
    if let Some(slot) = h.frames.remove(&id) {
        if let Some(r) = RafId::new(id) {
            h.event_loop.cancel_animation_frame(r);
        }
        h.free_callback(slot);
    }
    Ok(Value::UNDEFINED)
}

// ----- other Window operations -----

fn record_dialog(
    cx: &mut Cx<'_>,
    kind: &str,
    message: &str,
    default_value: Option<String>,
    accepted: bool,
    response: Option<String>,
) {
    if let Some(h) = host_opt(cx) {
        h.log(ConsoleLevel::Info, format!("{kind}: {message}"));
        if h.dialogs.len() < 500 {
            h.dialogs.push(crate::DialogEvent {
                kind: kind.to_owned(),
                message: message.to_owned(),
                default_value,
                accepted,
                response,
            });
        }
    }
}

fn w_alert(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    let text = if args.is_empty() { String::new() } else { arg_string(cx, &args, 0)? };
    record_dialog(cx, "alert", &text, None, true, None);
    Ok(Value::UNDEFINED)
}

fn w_confirm(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    let text = if args.is_empty() { String::new() } else { arg_string(cx, &args, 0)? };
    let accepted = host_opt(cx).is_some_and(|h| h.dialog_policy.accept);
    record_dialog(cx, "confirm", &text, None, accepted, None);
    Ok(Value::from(accepted))
}

fn w_prompt(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    let text = if args.is_empty() { String::new() } else { arg_string(cx, &args, 0)? };
    let default_val = if args.len() > 1 && !args.get(cx, 1).is_undefined() {
        Some(arg_string(cx, &args, 1)?)
    } else {
        None
    };
    let (accepted, response) = host_opt(cx).map_or((false, None), |h| {
        if h.dialog_policy.accept {
            let reply = h
                .dialog_policy
                .prompt_text
                .clone()
                .or_else(|| default_val.clone())
                .unwrap_or_default();
            (true, Some(reply))
        } else {
            (false, None)
        }
    });
    record_dialog(cx, "prompt", &text, default_val, accepted, response.clone());
    match response {
        Some(s) => Ok(cx.string(&s)),
        None => Ok(Value::NULL),
    }
}

fn w_noop(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    Ok(Value::UNDEFINED)
}

fn w_null(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    Ok(Value::NULL)
}

fn w_false(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    Ok(Value::FALSE)
}

fn w_true(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    Ok(Value::TRUE)
}

fn w_zero(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    Ok(Value::int(0))
}

fn w_one(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    Ok(Value::int(1))
}

fn w_document(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    let root = {
        let h = host!(cx);
        h.realm.doc.unwrap_or_else(|| h.doc.root())
    };
    Ok(crate::binding::wrap(cx, root))
}

fn realm_value(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    let which = args.captured(cx, 0).as_int().unwrap_or(0);
    let h = host!(cx);
    Ok(match which {
        0 => h.realm.location,
        1 => h.realm.navigator,
        2 => h.realm.history,
        3 => h.realm.screen,
        4 => h.realm.performance,
        _ => h.realm.console,
    })
}

fn w_local_storage(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    crate::collections::storage_object(cx, true)
}

fn w_session_storage(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    crate::collections::storage_object(cx, false)
}

fn w_inner_width(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    Ok(Value::from_u32(host!(cx).viewport.0))
}

fn w_inner_height(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    Ok(Value::from_u32(host!(cx).viewport.1))
}

fn w_name(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    let n = host!(cx).window_name.clone();
    Ok(cx.string(&n))
}

fn w_set_name(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    let n = arg_string(cx, &args, 0)?;
    host!(cx).window_name = n;
    Ok(Value::UNDEFINED)
}

fn w_origin(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    let o = host!(cx).url.origin();
    Ok(cx.string(&o))
}

fn w_event(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    Ok(host!(cx).window_event)
}

fn w_undefined(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    Ok(Value::UNDEFINED)
}

/// `postMessage(message, targetOriginOrOptions)`: cross-frame safe message
/// delivery in a later task (HTML §9.4.3).
fn w_post_message(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    crate::frames::post_message_window(cx, this, args)
}

fn w_get_computed_style(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    crate::cssom::get_computed_style(cx, this, args)
}

fn w_match_media(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    let query = arg_string(cx, &args, 0)?;
    let matched = {
        let h = host!(cx);
        let vp = feather_style::Viewport::new(h.viewport.0 as f32, h.viewport.1 as f32)
            .with_scripting(!h.script_disabled)
            .with_emulated_media(h.emulated_media);
        feather_style::media_matches(&query, &vp)
    };
    let o = cx.new_object();
    let mark = cx.roots_mark();
    cx.root(Value::object(o));
    let q = cx.string(&query);
    cx.define_value(o, "media", q, feather_js::ATTR_DEFAULT);
    cx.define_value(o, "matches", Value::boolean(matched), feather_js::ATTR_DEFAULT);
    static NOOP: NativeSpec = NativeSpec::function("", 0, plain_noop);
    for name in ["addListener", "removeListener", "addEventListener", "removeEventListener"] {
        let f = cx.native_function_with(&NOOP, name, &[]);
        cx.define_value(o, name, Value::object(f), feather_js::ATTR_HIDDEN);
    }
    cx.reset_roots(mark);
    Ok(Value::object(o))
}

fn plain_noop(_cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::UNDEFINED)
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn w_btoa(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    let v = args.get(cx, 0);
    let s = cx.to_string(v)?;
    let units = cx.string_units(s);
    let mut bytes = Vec::with_capacity(units.len());
    for u in units {
        if u > 0xFF {
            return Err(crate::util::dom_error(cx, "InvalidCharacterError", "The string contains characters outside of the Latin1 range."));
        }
        bytes.push(u as u8);
    }
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(BASE64[(n >> 18) as usize & 63] as char);
        out.push(BASE64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { BASE64[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { BASE64[n as usize & 63] as char } else { '=' });
    }
    Ok(cx.string(&out))
}

fn w_atob(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    let text = arg_string(cx, &args, 0)?;
    let mut data: Vec<u8> = text.bytes().filter(|b| !matches!(b, b'\t' | b'\n' | b'\x0C' | b'\r' | b' ')).collect();
    if data.len().is_multiple_of(4) {
        if data.ends_with(b"==") {
            data.truncate(data.len() - 2);
        } else if data.ends_with(b"=") {
            data.truncate(data.len() - 1);
        }
    }
    let bad = data.len() % 4 == 1 || data.iter().any(|b| !BASE64.contains(b));
    if bad {
        return Err(crate::util::dom_error(cx, "InvalidCharacterError", "The string to be decoded is not correctly encoded."));
    }
    let mut units: Vec<u16> = Vec::with_capacity(data.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0;
    for b in data {
        let v = BASE64.iter().position(|&c| c == b).unwrap_or(0) as u32;
        buffer = (buffer << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            units.push(((buffer >> bits) & 0xFF) as u16);
        }
    }
    Ok(cx.string_from_units(&units))
}

fn w_report_error(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    let e = args.get(cx, 0);
    crate::event::report_exception(cx, e);
    Ok(Value::UNDEFINED)
}

fn w_scroll_x(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    Ok(Value::number(host!(cx).scroll.0))
}

fn w_scroll_y(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    Ok(Value::number(host!(cx).scroll.1))
}

fn w_set_ignored(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    Ok(Value::UNDEFINED)
}

pub(crate) static WINDOW: Interface = Interface {
    attrs: &[
        ro("document", w_document),
        ro("customElements", crate::custom_elements::w_custom_elements),
        rw("name", w_name, w_set_name),
        ro("localStorage", w_local_storage),
        ro("sessionStorage", w_session_storage),
        ro("innerWidth", w_inner_width),
        ro("innerHeight", w_inner_height),
        ro("outerWidth", w_inner_width),
        ro("outerHeight", w_inner_height),
        ro("scrollX", w_scroll_x),
        ro("scrollY", w_scroll_y),
        ro("pageXOffset", w_scroll_x),
        ro("pageYOffset", w_scroll_y),
        ro("screenX", w_zero),
        ro("screenY", w_zero),
        ro("screenLeft", w_zero),
        ro("screenTop", w_zero),
        ro("devicePixelRatio", w_one),
        ro("length", crate::frames::window_length),
        ro("closed", w_false),
        ro("opener", w_null),
        ro("frameElement", crate::frames::frame_element),
        ro("origin", w_origin),
        ro("isSecureContext", w_true),
        ro("crossOriginIsolated", w_false),
        rw("event", w_event, w_set_ignored),
        rw("status", w_undefined, w_set_ignored),
    ],
    methods: &[
        op!("setTimeout", 1, set_timeout),
        op!("setInterval", 1, set_interval),
        op!("clearTimeout", 0, clear_timer),
        op!("clearInterval", 0, clear_timer),
        op!("queueMicrotask", 1, queue_microtask),
        op!("requestAnimationFrame", 1, request_animation_frame),
        op!("cancelAnimationFrame", 1, cancel_animation_frame),
        op!("alert", 0, w_alert),
        op!("confirm", 0, w_confirm),
        op!("prompt", 0, w_prompt),
        op!("print", 0, w_noop),
        op!("focus", 0, w_noop),
        op!("blur", 0, w_noop),
        op!("close", 0, w_noop),
        op!("stop", 0, w_noop),
        op!("open", 0, w_null),
        op!("postMessage", 1, w_post_message),
        op!("getComputedStyle", 1, w_get_computed_style),
        op!("matchMedia", 1, w_match_media),
        op!("scroll", 0, crate::cssom::w_scroll_to),
        op!("scrollTo", 0, crate::cssom::w_scroll_to),
        op!("scrollBy", 0, crate::cssom::w_scroll_by),
        op!("moveTo", 0, w_noop),
        op!("resizeTo", 0, w_noop),
        op!("getSelection", 0, w_null),
        op!("btoa", 1, w_btoa),
        op!("atob", 1, w_atob),
        op!("reportError", 1, w_report_error),
        op!("captureEvents", 0, w_noop),
        op!("releaseEvents", 0, w_noop),
    ],
    ..Interface::new("Window", Some(Iface::EventTarget))
};

// ----- Location -----

fn loc_part(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let which = args.captured(cx, 0).as_int().unwrap_or(0);
    let text = {
        let h = host!(cx);
        let u = match h.realm.frame.and(h.realm.doc) {
            Some(d) => h.document_url(d),
            None => &h.url,
        };
        match which {
            0 => u.href().to_string(),
            1 => u.origin(),
            2 => u.protocol().to_string(),
            3 => u.host().to_string(),
            4 => u.hostname().to_string(),
            5 => u.port().to_string(),
            6 => u.pathname().to_string(),
            7 => u.search().to_string(),
            _ => u.hash().to_string(),
        }
    };
    Ok(cx.string(&text))
}

/// Resolves `value` against the current realm's URL and requests navigation
/// (navigating a child frame in-place when inside an `<iframe>`, or setting
/// `HostState::navigation_request` for top-level pages).
pub(crate) fn request_navigation(h: &mut crate::host::HostState, value: &str) {
    let base = match h.realm.frame.and(h.realm.doc) {
        Some(d) => h.document_url(d),
        None => &h.url,
    };
    let target = base
        .join(value)
        .map(|u| u.href().to_string())
        .unwrap_or_else(|_| value.to_owned());
    if crate::frames::navigate_current(h, &target) {
        return;
    }
    h.navigation_request = Some(target);
}

fn w_set_location(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_window(cx, this)?;
    let value = arg_string(cx, &args, 0)?;
    request_navigation(host!(cx), &value);
    Ok(Value::UNDEFINED)
}

fn loc_set_part(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let which = args.captured(cx, 0).as_int().unwrap_or(0);
    let value = arg_string(cx, &args, 0)?;
    let h = host!(cx);
    if which == 8 {
        // A fragment change needs no navigation.
        let old = h.url.href().to_string();
        let mut url = h.url.clone();
        url.set_hash(&value);
        let hash = url.hash().to_string();
        if url.href() != old {
            h.url = url;
            let new = h.url.href().to_string();
            h.pending_hashchange.push((old, new));
            h.event_loop.post_task(TaskSource::DomManipulation, Task::HashChange);
        }
        crate::cssom::scroll_to_fragment(h, &hash);
        return Ok(Value::UNDEFINED);
    }
    if which == 0
        && h.realm.frame.is_none()
        && let Ok(url) = h.url.join(value.trim())
        && url.href_without_fragment() == h.url.href_without_fragment()
        && (!url.hash().is_empty() || value.trim().starts_with('#'))
    {
        let old = h.url.href().to_string();
        let hash = url.hash().to_string();
        if url.href() != old {
            h.url = url;
            let new = h.url.href().to_string();
            h.pending_hashchange.push((old, new));
            h.event_loop.post_task(TaskSource::DomManipulation, Task::HashChange);
        }
        crate::cssom::scroll_to_fragment(h, &hash);
        return Ok(Value::UNDEFINED);
    }
    let base = match h.realm.frame.and(h.realm.doc) {
        Some(d) => h.document_url(d).clone(),
        None => h.url.clone(),
    };
    let target = match which {
        0 => base.join(&value).map(|u| u.href().to_string()).unwrap_or(value),
        2 => {
            let mut u = base;
            u.set_protocol(&value);
            u.href().to_string()
        }
        3 => {
            let mut u = base;
            u.set_host(&value);
            u.href().to_string()
        }
        4 => {
            let mut u = base;
            u.set_hostname(&value);
            u.href().to_string()
        }
        5 => {
            let mut u = base;
            u.set_port(&value);
            u.href().to_string()
        }
        6 => {
            let mut u = base;
            u.set_pathname(&value);
            u.href().to_string()
        }
        7 => {
            let mut u = base;
            u.set_search(&value);
            u.href().to_string()
        }
        _ => value,
    };
    if crate::frames::navigate_current(h, &target) {
        return Ok(Value::UNDEFINED);
    }
    h.navigation_request = Some(target);
    Ok(Value::UNDEFINED)
}

fn loc_assign(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let value = arg_string(cx, &args, 0)?;
    request_navigation(host!(cx), &value);
    Ok(Value::UNDEFINED)
}

fn loc_reload(cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    let h = host!(cx);
    let target = match h.realm.frame.and(h.realm.doc) {
        Some(d) => h.document_url(d).href().to_string(),
        None => h.url.href().to_string(),
    };
    if crate::frames::navigate_current(h, &target) {
        return Ok(Value::UNDEFINED);
    }
    h.navigation_request = Some(target);
    Ok(Value::UNDEFINED)
}

pub(crate) static LOCATION: Interface = Interface {
    methods: &[
        op!("assign", 1, loc_assign),
        op!("replace", 1, loc_assign),
        op!("reload", 0, loc_reload),
    ],
    ..Interface::new("Location", None)
};

// ----- Navigator, History, Screen, Performance -----

fn nav_user_agent(cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    let ua = host!(cx).user_agent.clone();
    Ok(cx.string(&ua))
}

fn nav_app_version(cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    let ua = host!(cx).user_agent.clone();
    let v = ua.strip_prefix("Mozilla/").unwrap_or(&ua).to_string();
    Ok(cx.string(&v))
}

fn const_string(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    Ok(args.captured(cx, 0))
}

fn nav_platform(cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    let platform = host!(cx)
        .platform_override
        .clone()
        .unwrap_or_else(|| "Win32".to_owned());
    Ok(cx.string(&platform))
}

fn nav_language(cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    let langs = host!(cx).effective_languages();
    let first = langs.first().map_or("en-US", String::as_str);
    Ok(cx.string(first))
}

fn nav_languages(cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    let langs = host!(cx).effective_languages();
    let mark = cx.roots_mark();
    let mut vals = Vec::with_capacity(langs.len());
    for lang in &langs {
        let v = cx.string(lang);
        cx.root(v);
        vals.push(v);
    }
    let a = cx.array_from(&vals);
    cx.reset_roots(mark);
    Ok(Value::object(a))
}

fn nav_true(_cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::TRUE)
}

fn nav_false(_cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::FALSE)
}

fn nav_concurrency(_cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::int(4))
}

fn nav_zero(_cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::int(0))
}

fn nav_null(_cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::NULL)
}

fn geo_get_current_position(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let success = args.get(cx, 0);
    if !cx.is_callable(success) {
        return Err(cx.type_error(
            "Failed to execute 'getCurrentPosition' on 'Geolocation': parameter 1 is not of type 'Function'.",
        ));
    }
    let error = args.get(cx, 1);
    let error_cb = if error.is_nullish() {
        None
    } else if cx.is_callable(error) {
        Some(error)
    } else {
        return Err(cx.type_error(
            "Failed to execute 'getCurrentPosition' on 'Geolocation': parameter 2 is not of type 'Function'.",
        ));
    };
    let h = host!(cx);
    let slot = h.geo_requests.len() as u32;
    h.geo_requests.push(Some((success, error_cb)));
    h.event_loop
        .post_task(TaskSource::DomManipulation, Task::Geolocation(slot));
    Ok(Value::UNDEFINED)
}

fn geo_watch_position(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let success = args.get(cx, 0);
    if !cx.is_callable(success) {
        return Err(cx.type_error(
            "Failed to execute 'watchPosition' on 'Geolocation': parameter 1 is not of type 'Function'.",
        ));
    }
    let error = args.get(cx, 1);
    let error_cb = if error.is_nullish() {
        None
    } else if cx.is_callable(error) {
        Some(error)
    } else {
        return Err(cx.type_error(
            "Failed to execute 'watchPosition' on 'Geolocation': parameter 2 is not of type 'Function'.",
        ));
    };
    let h = host!(cx);
    let id = h.next_geo_watch_id;
    h.next_geo_watch_id = h.next_geo_watch_id.wrapping_add(1).max(1);
    h.geo_watches.insert(id, (success, error_cb));
    h.event_loop
        .post_task(TaskSource::DomManipulation, Task::GeolocationWatch(id));
    Ok(Value::from_u32(id))
}

fn geo_clear_watch(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let id = cx.to_uint32(args.get(cx, 0))?;
    host!(cx).geo_watches.remove(&id);
    Ok(Value::UNDEFINED)
}

fn nav_geolocation(cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    let cached = host!(cx).realm.geolocation;
    if cached.is_object() {
        return Ok(cached);
    }
    static GET_POS: NativeSpec = NativeSpec::function("getCurrentPosition", 1, geo_get_current_position);
    static WATCH_POS: NativeSpec = NativeSpec::function("watchPosition", 1, geo_watch_position);
    static CLEAR_WATCH: NativeSpec = NativeSpec::function("clearWatch", 1, geo_clear_watch);
    let obj = cx.new_object();
    let mark = cx.roots_mark();
    cx.root(Value::object(obj));
    for (spec, name) in [
        (&GET_POS, "getCurrentPosition"),
        (&WATCH_POS, "watchPosition"),
        (&CLEAR_WATCH, "clearWatch"),
    ] {
        let f = cx.native_function_with(spec, name, &[]);
        cx.define_value(obj, name, Value::object(f), feather_js::ATTR_DEFAULT);
    }
    cx.reset_roots(mark);
    let val = Value::object(obj);
    host!(cx).realm.geolocation = val;
    Ok(val)
}

/// Delivers a `GeolocationPosition` or `GeolocationPositionError` (code 2)
/// to `(success, error)` callbacks on the event loop.
pub(crate) fn deliver_geolocation(
    cx: &mut Cx<'_>,
    success: Value,
    error: Option<Value>,
) -> JsResult<()> {
    let geo = host!(cx).geolocation_override;
    let mark = cx.roots_mark();
    cx.root(success);
    if let Some(e) = error {
        cx.root(e);
    }
    let result = if let Some(geo) = geo {
        let coords = cx.new_object();
        cx.root(Value::object(coords));
        cx.define_value(coords, "latitude", Value::number(geo.latitude), feather_js::ATTR_DEFAULT);
        cx.define_value(coords, "longitude", Value::number(geo.longitude), feather_js::ATTR_DEFAULT);
        cx.define_value(coords, "accuracy", Value::number(geo.accuracy), feather_js::ATTR_DEFAULT);
        cx.define_value(coords, "altitude", Value::NULL, feather_js::ATTR_DEFAULT);
        cx.define_value(coords, "altitudeAccuracy", Value::NULL, feather_js::ATTR_DEFAULT);
        cx.define_value(coords, "heading", Value::NULL, feather_js::ATTR_DEFAULT);
        cx.define_value(coords, "speed", Value::NULL, feather_js::ATTR_DEFAULT);
        let pos = cx.new_object();
        cx.root(Value::object(pos));
        cx.define_value(pos, "coords", Value::object(coords), feather_js::ATTR_DEFAULT);
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_millis() as f64);
        cx.define_value(pos, "timestamp", Value::number(ts), feather_js::ATTR_DEFAULT);
        run_callback(cx, success, Value::UNDEFINED, &[Value::object(pos)])
    } else if let Some(err_cb) = error {
        let err_obj = cx.new_object();
        cx.root(Value::object(err_obj));
        cx.define_value(err_obj, "code", Value::int(2), feather_js::ATTR_DEFAULT);
        let msg = cx.string("Geolocation position unavailable");
        cx.define_value(err_obj, "message", msg, feather_js::ATTR_DEFAULT);
        cx.define_value(err_obj, "PERMISSION_DENIED", Value::int(1), feather_js::ATTR_DEFAULT);
        cx.define_value(err_obj, "POSITION_UNAVAILABLE", Value::int(2), feather_js::ATTR_DEFAULT);
        cx.define_value(err_obj, "TIMEOUT", Value::int(3), feather_js::ATTR_DEFAULT);
        run_callback(cx, err_cb, Value::UNDEFINED, &[Value::object(err_obj)])
    } else {
        Ok(())
    };
    cx.reset_roots(mark);
    result
}

pub(crate) static NAVIGATOR: Interface = Interface {
    attrs: &[
        ro("userAgent", nav_user_agent),
        ro("appVersion", nav_app_version),
        ro("platform", nav_platform),
        ro("language", nav_language),
        ro("languages", nav_languages),
        ro("onLine", nav_true),
        ro("cookieEnabled", nav_true),
        ro("pdfViewerEnabled", nav_false),
        ro("webdriver", nav_false),
        ro("hardwareConcurrency", nav_concurrency),
        ro("maxTouchPoints", nav_zero),
        ro("doNotTrack", nav_null),
        ro("geolocation", nav_geolocation),
    ],
    methods: &[op!("javaEnabled", 0, nav_false), op!("sendBeacon", 1, nav_false)],
    ..Interface::new("Navigator", None)
};

fn hist_length(cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    let len = host!(cx).history_length.max(1).min(u32::MAX as usize) as u32;
    Ok(Value::from_u32(len))
}

fn hist_state(cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    Ok(host!(cx).history_state)
}

fn hist_update_state(cx: &mut Cx<'_>, args: &Args, push: bool) -> JsResult<Value> {
    let state = args.get(cx, 0);
    let url = args.get(cx, 2);
    let url = if url.is_nullish() { None } else { Some(cx.to_rust_string(url)?) };
    let h = host!(cx);
    let next_url = if let Some(u) = url {
        match h.url.join(&u) {
            Ok(new) if new.origin() == h.url.origin() => new,
            _ => {
                return Err(crate::util::dom_error(cx, "SecurityError", "The URL cannot be used in this document."));
            }
        }
    } else {
        h.url.clone()
    };
    h.url = next_url.clone();
    h.history_state = state;
    if push {
        let forward_dropped = h.history_entries.len().saturating_sub(h.history_index + 1);
        h.history_entries.truncate(h.history_index + 1);
        h.history_entries.push((next_url, state));
        h.history_index = h.history_entries.len() - 1;
        h.history_length = h.history_length.saturating_sub(forward_dropped).saturating_add(1);
    } else if let Some(entry) = h.history_entries.get_mut(h.history_index) {
        *entry = (next_url, state);
    } else {
        h.history_entries.push((next_url, state));
        h.history_index = h.history_entries.len() - 1;
    }
    Ok(Value::UNDEFINED)
}

fn hist_push(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    hist_update_state(cx, &args, true)
}

fn hist_replace(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    hist_update_state(cx, &args, false)
}

fn hist_travel(cx: &mut Cx<'_>, delta: i32) -> JsResult<Value> {
    let h = host!(cx);
    if delta == 0 {
        h.history_request = Some(0);
        return Ok(Value::UNDEFINED);
    }
    let cur = h.history_index as isize;
    let target = cur.saturating_add(delta as isize);
    let len = h.history_entries.len() as isize;
    if target >= 0 && target < len {
        let old = h.url.href().to_string();
        let old_base = h.url.href_without_fragment().to_string();
        h.history_index = target as usize;
        let (new_url, new_state) = h.history_entries[h.history_index].clone();
        let new = new_url.href().to_string();
        let new_base = new_url.href_without_fragment().to_string();
        let new_hash = new_url.hash().to_string();
        h.url = new_url;
        h.history_state = new_state;
        h.pending_popstate.push(new_state);
        h.event_loop.post_task(TaskSource::DomManipulation, Task::PopState);
        if new != old && new_base == old_base {
            h.pending_hashchange.push((old, new));
            h.event_loop.post_task(TaskSource::DomManipulation, Task::HashChange);
            crate::cssom::scroll_to_fragment(h, &new_hash);
        }
    } else {
        let cross_delta = if target < 0 {
            target.clamp(i32::MIN as isize, i32::MAX as isize) as i32
        } else {
            (target - (len - 1)).clamp(i32::MIN as isize, i32::MAX as isize) as i32
        };
        h.history_request = Some(cross_delta);
    }
    Ok(Value::UNDEFINED)
}

fn hist_back(cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    hist_travel(cx, -1)
}

fn hist_forward(cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    hist_travel(cx, 1)
}

fn hist_go(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let delta = if args.is_empty() || args.get(cx, 0).is_undefined() {
        0
    } else {
        cx.to_int32(args.get(cx, 0))?
    };
    hist_travel(cx, delta)
}

fn hist_noop(_cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::UNDEFINED)
}

fn hist_restoration(cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    Ok(cx.string("auto"))
}

pub(crate) static HISTORY: Interface = Interface {
    attrs: &[
        ro("length", hist_length),
        ro("state", hist_state),
        rw("scrollRestoration", hist_restoration, hist_noop),
    ],
    methods: &[
        op!("pushState", 2, hist_push),
        op!("replaceState", 2, hist_replace),
        op!("back", 0, hist_back),
        op!("forward", 0, hist_forward),
        op!("go", 0, hist_go),
    ],
    ..Interface::new("History", None)
};

fn screen_width(cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::from_u32(host!(cx).viewport.0))
}

fn screen_height(cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::from_u32(host!(cx).viewport.1))
}

fn screen_depth(_cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::int(24))
}

pub(crate) static SCREEN: Interface = Interface {
    attrs: &[
        ro("width", screen_width),
        ro("height", screen_height),
        ro("availWidth", screen_width),
        ro("availHeight", screen_height),
        ro("colorDepth", screen_depth),
        ro("pixelDepth", screen_depth),
    ],
    ..Interface::new("Screen", None)
};

fn perf_now(cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::number(host!(cx).now_ms()))
}

fn perf_origin(cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::number(host!(cx).time_origin))
}

fn perf_entries(cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::object(cx.new_array(0)))
}

pub(crate) static PERFORMANCE: Interface = Interface {
    attrs: &[ro("timeOrigin", perf_origin)],
    methods: &[
        op!("now", 0, perf_now),
        op!("mark", 1, hist_noop),
        op!("measure", 1, hist_noop),
        op!("clearMarks", 0, hist_noop),
        op!("clearMeasures", 0, hist_noop),
        op!("getEntries", 0, perf_entries),
        op!("getEntriesByName", 1, perf_entries),
        op!("getEntriesByType", 1, perf_entries),
    ],
    ..Interface::new("Performance", Some(Iface::EventTarget))
};

// ----- console -----

/// A short text form of a value for the console.
pub(crate) fn display(cx: &mut Cx<'_>, value: Value, depth: u32) -> String {
    if let Some(s) = value.as_string() {
        return cx.string_lossy(s);
    }
    if value.is_undefined() {
        return "undefined".into();
    }
    if value.is_null() {
        return "null".into();
    }
    let Some(o) = value.as_object() else {
        return match cx.to_rust_string(value) {
            Ok(s) => s,
            Err(_) => {
                let _ = cx.take_exception();
                "?".into()
            }
        };
    };
    if cx.is_callable(value) {
        return "[function]".into();
    }
    if let Some(n) = crate::binding::node_of(cx, value)
        && let Some(h) = host_opt(cx)
    {
        return match h.doc.kind(n) {
            feather_dom::NodeKind::Element => format!("<{}>", crate::dom::qualified_name(h, n).to_ascii_lowercase()),
            feather_dom::NodeKind::Text => format!("#text {:?}", h.doc.text(n).unwrap_or("")),
            feather_dom::NodeKind::Document => "#document".into(),
            _ => "[node]".into(),
        };
    }
    // Errors: their name and message.
    let error_proto = cx.intrinsic(feather_js::Intrinsic::ErrorPrototype);
    if inherits(cx, o, error_proto) {
        let (name, message) = cx.describe_exception(value);
        return if message.is_empty() { name } else { format!("{name}: {message}") };
    }
    if depth > 1 {
        return "{…}".into();
    }
    if cx.is_array(value).unwrap_or(false) {
        let len = cx.length_of(o).unwrap_or(0).min(100);
        let mut parts = Vec::new();
        for i in 0..len {
            let key = cx.index_key(i);
            let v = cx.get(o, key, value).unwrap_or(Value::UNDEFINED);
            parts.push(display_nested(cx, v, depth + 1));
        }
        return format!("[{}]", parts.join(", "));
    }
    let keys = cx.own_keys(o).unwrap_or_default();
    let mut parts = Vec::new();
    for key in keys.into_iter().take(20) {
        let kv = cx.key_value(key);
        if kv.is_symbol() {
            continue;
        }
        let name = display(cx, kv, depth + 1);
        let v = cx.get(o, key, value).unwrap_or(Value::UNDEFINED);
        parts.push(format!("{name}: {}", display_nested(cx, v, depth + 1)));
    }
    if parts.is_empty() {
        return match cx.to_rust_string(value) {
            Ok(s) => s,
            Err(_) => {
                let _ = cx.take_exception();
                "{}".into()
            }
        };
    }
    format!("{{{}}}", parts.join(", "))
}

fn inherits(cx: &mut Cx<'_>, o: ObjRef, proto: ObjRef) -> bool {
    let mut at = Value::object(o);
    for _ in 0..64 {
        let Some(obj) = at.as_object() else {
            return false;
        };
        match cx.get_prototype_of(obj) {
            Ok(p) if p == Value::object(proto) => return true,
            Ok(p) => at = p,
            Err(_) => {
                let _ = cx.take_exception();
                return false;
            }
        }
    }
    false
}

fn display_nested(cx: &mut Cx<'_>, value: Value, depth: u32) -> String {
    if let Some(s) = value.as_string() {
        return format!("{:?}", cx.string_lossy(s));
    }
    display(cx, value, depth)
}

fn console_log(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let level = match args.captured(cx, 0).as_int().unwrap_or(0) {
        1 => ConsoleLevel::Info,
        2 => ConsoleLevel::Warn,
        3 => ConsoleLevel::Error,
        4 => ConsoleLevel::Debug,
        _ => ConsoleLevel::Log,
    };
    let mut parts = Vec::with_capacity(args.len());
    for i in 0..args.len() {
        let v = args.get(cx, i);
        parts.push(display(cx, v, 0));
    }
    let mut text = parts.join(" ");
    if text.len() > 64 * 1024 {
        let mut cut = 64 * 1024;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
        text.push('…');
    }
    if let Some(h) = host_opt(cx) {
        h.log(level, text);
    }
    Ok(Value::UNDEFINED)
}

fn console_assert(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let ok = cx.to_boolean(args.get(cx, 0));
    if !ok {
        let mut parts = vec!["Assertion failed".to_string()];
        for i in 1..args.len() {
            let v = args.get(cx, i);
            parts.push(display(cx, v, 0));
        }
        if let Some(h) = host_opt(cx) {
            h.log(ConsoleLevel::Error, parts.join(" "));
        }
    }
    Ok(Value::UNDEFINED)
}

fn make_console(cx: &mut Cx<'_>) -> ObjRef {
    static LOG: NativeSpec = NativeSpec::function("log", 0, console_log);
    static ASSERT: NativeSpec = NativeSpec::function("assert", 0, console_assert);
    static NOOP: NativeSpec = NativeSpec::function("", 0, plain_noop);
    let console = cx.new_object();
    let mark = cx.roots_mark();
    cx.root(Value::object(console));
    for (name, level) in [
        ("log", 0),
        ("info", 1),
        ("warn", 2),
        ("error", 3),
        ("debug", 4),
        ("trace", 4),
        ("dir", 0),
        ("dirxml", 0),
        ("table", 0),
    ] {
        let f = cx.native_function_with(&LOG, name, &[Value::int(level)]);
        cx.define_value(console, name, Value::object(f), feather_js::ATTR_DEFAULT);
    }
    let f = cx.native_function_with(&ASSERT, "assert", &[]);
    cx.define_value(console, "assert", Value::object(f), feather_js::ATTR_DEFAULT);
    for name in ["group", "groupCollapsed", "groupEnd", "time", "timeEnd", "timeLog", "count", "countReset", "clear", "profile", "profileEnd"] {
        let f = cx.native_function_with(&NOOP, name, &[]);
        cx.define_value(console, name, Value::object(f), feather_js::ATTR_DEFAULT);
    }
    cx.reset_roots(mark);
    console
}

/// `{x, y, width, height, top, right, bottom, left}` all zero: layout is
/// not reachable from script yet.
pub(crate) fn empty_rect(cx: &mut Cx<'_>) -> JsResult<Value> {
    let o = cx.new_object();
    let mark = cx.roots_mark();
    cx.root(Value::object(o));
    for name in ["x", "y", "width", "height", "top", "right", "bottom", "left"] {
        cx.define_value(o, name, Value::int(0), feather_js::ATTR_DEFAULT);
    }
    cx.reset_roots(mark);
    Ok(Value::object(o))
}

// ----- named properties (`window.someId`) -----

/// The element `window[name]` names: the first element with that id, or
/// an `embed`, `form`, `img` or `object` with that name.
fn named_element(h: &crate::host::HostState, name: &str) -> Option<feather_dom::NodeId> {
    if name.is_empty() {
        return None;
    }
    let doc = &h.doc;
    let by_id = doc.element_by_id(name);
    let root = doc.root();
    let mut at = doc.first_child(root);
    let mut by_name = None;
    let mut steps = 0usize;
    while let Some(n) = at {
        if Some(n) == by_id {
            return by_id;
        }
        if doc.kind(n) == feather_dom::NodeKind::Element
            && doc.attribute(n, feather_dom::atom::NAME) == Some(name)
            && ["embed", "form", "img", "object"]
                .iter()
                .any(|t| doc.lookup_atom(t).is_some_and(|a| doc.is_html_element(n, a)))
        {
            by_name = Some(n);
            break;
        }
        steps += 1;
        if steps > 200_000 {
            break;
        }
        at = crate::util::next_in_tree(doc, root, n);
    }
    by_name.or(by_id)
}

fn named_key(cx: &mut Cx<'_>, key_value: Value) -> JsResult<Option<String>> {
    if key_value.is_symbol() {
        return Ok(None);
    }
    Ok(Some(cx.to_rust_string(key_value)?))
}

fn named_lookup(cx: &mut Cx<'_>, target: ObjRef, key_value: Value) -> JsResult<Option<Value>> {
    let Some(name) = named_key(cx, key_value)? else {
        return Ok(None);
    };
    let key = cx.to_property_key(key_value)?;
    if cx.get_own_property(target, key)?.is_some() {
        return Ok(None);
    }
    let node = match host_opt(cx) {
        Some(h) => named_element(h, &name),
        None => None,
    };
    Ok(node.map(|n| crate::binding::wrap(cx, n)))
}

fn wp_get(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let target = args.get(cx, 0);
    let key_value = args.get(cx, 1);
    let receiver = args.get(cx, 2);
    let Some(t) = target.as_object() else {
        return Ok(Value::UNDEFINED);
    };
    if let Some(v) = named_lookup(cx, t, key_value)? {
        return Ok(v);
    }
    let key = cx.to_property_key(key_value)?;
    cx.get(t, key, receiver)
}

fn wp_has(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let target = args.get(cx, 0);
    let key_value = args.get(cx, 1);
    let Some(t) = target.as_object() else {
        return Ok(Value::FALSE);
    };
    if named_lookup(cx, t, key_value)?.is_some() {
        return Ok(Value::TRUE);
    }
    let key = cx.to_property_key(key_value)?;
    Ok(Value::boolean(cx.has_property(t, key)?))
}

fn wp_get_own(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let target = args.get(cx, 0);
    let key_value = args.get(cx, 1);
    let Some(t) = target.as_object() else {
        return Ok(Value::UNDEFINED);
    };
    if let Some(v) = named_lookup(cx, t, key_value)? {
        return crate::collections::descriptor_object(cx, v, true, false);
    }
    let reflect = cx.intrinsic(feather_js::Intrinsic::Reflect);
    let key = cx.key("getOwnPropertyDescriptor");
    let f = cx.get(reflect, key, Value::object(reflect))?;
    cx.call(f, Value::object(reflect), &[target, key_value])
}

fn wp_define(_cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    // The named properties object refuses new properties.
    Ok(Value::FALSE)
}

fn wp_delete(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let target = args.get(cx, 0);
    let key_value = args.get(cx, 1);
    let Some(t) = target.as_object() else {
        return Ok(Value::FALSE);
    };
    if named_lookup(cx, t, key_value)?.is_some() {
        return Ok(Value::FALSE);
    }
    let key = cx.to_property_key(key_value)?;
    Ok(Value::boolean(cx.delete(t, key)?))
}

fn wp_set_proto(_cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::FALSE)
}

/// Puts the named properties object between `Window.prototype` and
/// `EventTarget.prototype`.
fn install_named_properties(cx: &mut Cx<'_>) {
    static TRAPS: [NativeSpec; 6] = [
        NativeSpec::function("get", 3, wp_get),
        NativeSpec::function("has", 2, wp_has),
        NativeSpec::function("getOwnPropertyDescriptor", 2, wp_get_own),
        NativeSpec::function("defineProperty", 3, wp_define),
        NativeSpec::function("deleteProperty", 2, wp_delete),
        NativeSpec::function("setPrototypeOf", 2, wp_set_proto),
    ];
    let (Some(window_proto), Some(target_proto)) =
        (proto_of(cx, Iface::Window).as_object(), proto_of(cx, Iface::EventTarget).as_object())
    else {
        return;
    };
    let mark = cx.roots_mark();
    let target = cx.new_object_with_proto(Value::object(target_proto));
    cx.root(Value::object(target));
    let tag = cx.string("WindowProperties");
    let tag_key = feather_js::WellKnown::ToStringTag.key();
    let _ = cx.define_own_property(
        target,
        tag_key,
        &feather_js::Descriptor {
            value: Some(tag),
            writable: Some(false),
            enumerable: Some(false),
            configurable: Some(true),
            ..feather_js::Descriptor::default()
        },
    );
    let handler = cx.new_object();
    cx.root(Value::object(handler));
    for spec in &TRAPS {
        let f = cx.native_function_with(spec, spec.name, &[]);
        cx.define_value(handler, spec.name, Value::object(f), feather_js::ATTR_HIDDEN);
    }
    let proxy = cx.new_proxy(target, handler);
    cx.root(Value::object(proxy));
    let _ = cx.set_prototype_of(window_proto, Value::object(proxy));
    if let Some(h) = host_opt(cx) {
        h.realm.helpers.push(Value::object(proxy));
    }
    cx.reset_roots(mark);
}

// ----- install -----

fn singleton(cx: &mut Cx<'_>, iface: Iface) -> Value {
    let proto = proto_of(cx, iface);
    Value::object(cx.new_host_object(proto, word(TAG_PLAIN, 0), &[]))
}

pub(crate) fn install(cx: &mut Cx<'_>) {
    let global = cx.global_object();
    let window = Value::object(global);
    for name in ["window", "self", "frames", "top", "parent"] {
        cx.define_value(global, name, window, feather_js::ATTR_CONFIGURABLE | feather_js::ATTR_ENUMERABLE);
    }
    let location = singleton(cx, Iface::Location);
    let navigator = singleton(cx, Iface::Navigator);
    let history = singleton(cx, Iface::History);
    let screen = singleton(cx, Iface::Screen);
    let performance = singleton(cx, Iface::Performance);
    let console = Value::object(make_console(cx));
    if let Some(h) = host_opt(cx) {
        h.realm.location = location;
        h.realm.navigator = navigator;
        h.realm.history = history;
        h.realm.screen = screen;
        h.realm.performance = performance;
        h.realm.console = console;
    }
    // Window's singletons as accessors on its prototype.
    static GET: NativeSpec = NativeSpec::function("", 0, realm_value);
    static SET_LOCATION: NativeSpec = NativeSpec::function("set location", 1, w_set_location);
    if let Some(proto) = proto_of(cx, Iface::Window).as_object() {
        for (i, name) in ["location", "navigator", "history", "screen", "performance", "console"].iter().enumerate() {
            let get = cx.native_function_with(&GET, &format!("get {name}"), &[Value::int(i as i32)]);
            let set = if i == 0 {
                Value::object(cx.native_function_with(&SET_LOCATION, "set location", &[]))
            } else {
                Value::UNDEFINED
            };
            let key = cx.key(name);
            let _ = cx.define_own_property(
                proto,
                key,
                &feather_js::Descriptor {
                    get: Some(Value::object(get)),
                    set: Some(set),
                    enumerable: Some(true),
                    configurable: Some(true),
                    ..feather_js::Descriptor::default()
                },
            );
        }
        cx.define_value(global, "console", console, feather_js::ATTR_HIDDEN);
    }
    // Location's parts.
    static LOC_GET: NativeSpec = NativeSpec::function("", 0, loc_part);
    static LOC_SET: NativeSpec = NativeSpec::function("", 1, loc_set_part);
    if let Some(loc) = location.as_object() {
        let parts = ["href", "origin", "protocol", "host", "hostname", "port", "pathname", "search", "hash"];
        for (i, name) in parts.iter().enumerate() {
            let get = cx.native_function_with(&LOC_GET, &format!("get {name}"), &[Value::int(i as i32)]);
            let set = if i == 1 {
                Value::UNDEFINED
            } else {
                Value::object(cx.native_function_with(&LOC_SET, &format!("set {name}"), &[Value::int(i as i32)]))
            };
            let key = cx.key(name);
            let _ = cx.define_own_property(
                loc,
                key,
                &feather_js::Descriptor {
                    get: Some(Value::object(get)),
                    set: Some(set),
                    enumerable: Some(true),
                    configurable: Some(false),
                    ..feather_js::Descriptor::default()
                },
            );
        }
        let f = cx.native_function_with(&LOC_GET, "toString", &[Value::int(0)]);
        cx.define_value(loc, "toString", Value::object(f), 0);
    }
    // Navigator's constant strings.
    static CONST: NativeSpec = NativeSpec::function("", 0, const_string);
    if let Some(nav) = proto_of(cx, Iface::Navigator).as_object() {
        for (name, value) in [
            ("appCodeName", "Mozilla"),
            ("appName", "Netscape"),
            ("product", "Gecko"),
            ("productSub", "20030107"),
            ("vendor", ""),
            ("vendorSub", ""),
            ("oscpu", "Windows NT 10.0"),
        ] {
            let v = cx.string(value);
            let get = cx.native_function_with(&CONST, &format!("get {name}"), &[v]);
            let key = cx.key(name);
            let _ = cx.define_own_property(
                nav,
                key,
                &feather_js::Descriptor {
                    get: Some(Value::object(get)),
                    set: Some(Value::UNDEFINED),
                    enumerable: Some(true),
                    configurable: Some(true),
                    ..feather_js::Descriptor::default()
                },
            );
        }
    }
    // Event handler attributes.
    for iface in [Iface::HTMLElement, Iface::Document, Iface::Window, Iface::SVGElement, Iface::MathMLElement] {
        if let Some(proto) = proto_of(cx, iface).as_object() {
            define_handlers(cx, proto, GLOBAL_HANDLERS);
        }
    }
    for iface in [Iface::Window, Iface::HTMLBodyElement, Iface::HTMLFrameSetElement] {
        if let Some(proto) = proto_of(cx, iface).as_object() {
            define_handlers(cx, proto, WINDOW_HANDLERS);
        }
    }
    if let Some(proto) = proto_of(cx, Iface::Document).as_object() {
        define_handlers(cx, proto, &["readystatechange", "visibilitychange", "DOMContentLoaded"]);
    }
    // The pieces that need captured values.
    crate::event::install_members(cx);
    crate::forms::install(cx);
    crate::dom::install_document_extras(cx);
    crate::dom::install_attr_fields(cx);
    crate::elements::install_hyperlinks(cx);
    crate::elements::install_tables(cx);
    crate::elements::install_rows(cx);
    crate::elements::install_numbers(cx);
    crate::misc::install_static_range(cx);
    crate::misc::install_traversers(cx);
    crate::misc::install_url(cx);
    crate::misc::install_params(cx);
    let notify = crate::misc::make_notify_helper(cx);
    let slotchange = crate::dom::make_slotchange_helper(cx);
    if let Some(h) = host_opt(cx) {
        h.realm.helpers.push(notify);
        h.realm.slotchange_helper = slotchange;
    }
    install_named_properties(cx);
    install_css_namespace(cx);
}

/// The `CSS` namespace: `escape` and `supports`.
fn install_css_namespace(cx: &mut Cx<'_>) {
    static ESCAPE: NativeSpec = NativeSpec::function("escape", 1, css_escape);
    static SUPPORTS: NativeSpec = NativeSpec::function("supports", 1, css_supports);
    let global = cx.global_object();
    let mark = cx.roots_mark();
    let o = cx.new_object();
    cx.root(Value::object(o));
    for (spec, name) in [(&ESCAPE, "escape"), (&SUPPORTS, "supports")] {
        let f = cx.native_function_with(spec, name, &[]);
        cx.define_value(o, name, Value::object(f), feather_js::ATTR_HIDDEN);
    }
    let tag = cx.string("CSS");
    let _ = cx.define_own_property(
        o,
        feather_js::WellKnown::ToStringTag.key(),
        &feather_js::Descriptor {
            value: Some(tag),
            writable: Some(false),
            enumerable: Some(false),
            configurable: Some(true),
            ..feather_js::Descriptor::default()
        },
    );
    cx.define_value(global, "CSS", Value::object(o), feather_js::ATTR_HIDDEN);
    cx.reset_roots(mark);
}

/// CSSOM §7.1 "serialize an identifier".
fn css_escape(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if args.is_empty() {
        return Err(cx.type_error("Failed to execute 'escape' on 'CSS': 1 argument required, but only 0 present."));
    }
    let v = args.get(cx, 0);
    let s = cx.to_string(v)?;
    let units = cx.string_units(s);
    let chars: Vec<char> = char::decode_utf16(units.iter().copied()).map(|c| c.unwrap_or('\u{fffd}')).collect();
    let first_dash = chars.first() == Some(&'-');
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate() {
        match c {
            '\0' => out.push('\u{fffd}'),
            '\u{1}'..='\u{1f}' | '\u{7f}' => out.push_str(&format!("\\{:x} ", c as u32)),
            '0'..='9' if i == 0 || (i == 1 && first_dash) => out.push_str(&format!("\\{:x} ", c as u32)),
            '-' if i == 0 && chars.len() == 1 => out.push_str("\\-"),
            c if c as u32 >= 0x80 || c == '-' || c == '_' || c.is_ascii_alphanumeric() => out.push(c),
            c => {
                out.push('\\');
                out.push(c);
            }
        }
    }
    Ok(cx.string(&out))
}

/// `CSS.supports(property, value)` or `CSS.supports(conditionText)`.
fn css_supports(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if args.is_empty() {
        return Err(cx.type_error("Failed to execute 'supports' on 'CSS': 1 argument required, but only 0 present."));
    }
    let first = arg_string(cx, &args, 0)?;
    let condition = if args.len() >= 2 {
        let value = arg_string(cx, &args, 1)?;
        format!("({first}: {value})")
    } else {
        first
    };
    let ok = feather_style::supports(&condition)
        || (args.len() < 2 && feather_style::supports(&format!("({condition})")));
    Ok(Value::boolean(ok))
}

/// Calls a timer's or frame's callback (a string is run as a script).
pub(crate) fn run_callback(cx: &mut Cx<'_>, function: Value, this: Value, args: &[Value]) -> JsResult<()> {
    let result = if let Some(s) = function.as_string() {
        let source = cx.string_lossy(s);
        let realm = cx.current_realm();
        cx.eval_script_nested(&source, realm).map(|_| ())
    } else {
        cx.call(function, this, args).map(|_| ())
    };
    match result {
        Err(Thrown::Exception) => {
            let e = cx.take_exception();
            crate::event::report_exception(cx, e);
            Ok(())
        }
        other => other,
    }
}
