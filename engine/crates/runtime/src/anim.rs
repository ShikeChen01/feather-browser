//! Animations for script: the document timeline that styling runs CSS
//! animations and transitions on (feather-style's `Animations`), their
//! events (`AnimationEvent`, `TransitionEvent`), and the natives of the
//! Web Animations objects (`anim.js`: `getAnimations()`,
//! `Element.animate()`, `Animation`, `KeyframeEffect`, ...).
//!
//! The timeline moves at each "update the rendering" step
//! ([`update_rendering`]), which styles the page, dispatches the events
//! styling produced and lets the `Animation` objects settle their
//! promises. When a host renders the page itself (the viewer), it gives
//! the events of its own timeline instead ([`dispatch`]), and this
//! timeline only serves `getComputedStyle`.
//!
//! Nothing is held for a page without animations: the timeline allocates
//! only once an element declares one, the script half is compiled on
//! first use, and a script animation's keyframes live in one small sheet
//! made only when `animate()` is called.

use std::rc::Rc;

use feather_dom::{NodeId, NodeKind};
use feather_js::{Args, Cx, JsResult, NativeSpec, Value};
use feather_style::{AnimationControl, AnimationEvent, AnimationKey, PseudoElement, ScriptTiming};

use crate::binding::{Iface, host, host_opt, node_of, wrap};
use crate::event::TargetKey;
use crate::host::HostState;

/// The most script animations' keyframes kept at once.
const MAX_SCRIPT_KEYFRAMES: usize = 4096;

/// The script half's state, made on first use.
#[derive(Default)]
pub(crate) struct AnimState {
    /// The keyframes of script animations: (id, `@keyframes` text).
    pub keyframes: Vec<(u64, String)>,
    /// They, parsed, while there are any.
    pub sheet: Option<Rc<feather_css::Stylesheet>>,
    /// Bumped by every change script makes, for the style cache.
    pub epoch: u64,
    /// Called after each update of the rendering (settles promises).
    pub hook: Value,
    /// Script animations made, for their keyframes' names.
    pub made: u64,
}

impl AnimState {
    pub(crate) fn trace(&self, mark: &mut dyn FnMut(Value)) {
        mark(self.hook);
    }
}

fn state(h: &mut HostState) -> &mut AnimState {
    h.anim.get_or_insert_with(Box::default)
}

/// The style cache's key for what script changed.
pub(crate) fn epoch(h: &HostState) -> u64 {
    h.anim.as_ref().map_or(0, |a| a.epoch)
}

/// The sheet of script animations' keyframes, if there is one.
pub(crate) fn script_sheet(h: &HostState) -> Option<Rc<feather_css::Stylesheet>> {
    h.anim.as_ref().and_then(|a| a.sheet.clone())
}

fn rebuild_sheet(a: &mut AnimState) {
    a.epoch += 1;
    if a.keyframes.is_empty() {
        a.sheet = None;
        return;
    }
    let mut text = String::new();
    for (_, k) in &a.keyframes {
        text.push_str(k);
        text.push('\n');
    }
    a.sheet = Some(Rc::new(feather_css::parse_stylesheet(&text)));
}

/// Moves the timeline to now and restyles; then the events styling made
/// are dispatched, the `Animation` objects told, and keyframes of script
/// animations that are gone dropped. The runtime's "update animations
/// and send events" step.
pub(crate) fn update_rendering(cx: &mut Cx<'_>) -> JsResult<()> {
    let events = {
        let Some(h) = host_opt(cx) else {
            return Ok(());
        };
        if h.anim_external {
            return Ok(());
        }
        let now = h.now_ms();
        h.animations.tick(now);
        crate::cssom::ensure_styles(h);
        prune(h);
        std::mem::take(&mut h.anim_events)
    };
    dispatch_events(cx, events)?;
    call_hook(cx)
}

/// Dispatches events of a host's own timeline (the viewer's).
pub(crate) fn dispatch(cx: &mut Cx<'_>, events: Vec<AnimationEvent>) -> JsResult<()> {
    if let Some(h) = host_opt(cx) {
        h.anim_external = true;
        h.anim_events.clear();
    }
    dispatch_events(cx, events)?;
    call_hook(cx)
}

fn call_hook(cx: &mut Cx<'_>) -> JsResult<()> {
    let hook = host_opt(cx).and_then(|h| h.anim.as_ref()).map_or(Value::UNDEFINED, |a| a.hook);
    if cx.is_callable(hook) {
        cx.call(hook, Value::UNDEFINED, &[])?;
    }
    Ok(())
}

/// Drops the keyframes of script animations that no longer run.
fn prune(h: &mut HostState) {
    let Some(a) = h.anim.as_mut() else {
        return;
    };
    if a.keyframes.is_empty() {
        return;
    }
    let live: Vec<u64> = h.animations.running().iter().filter_map(|i| i.script).collect();
    let before = a.keyframes.len();
    a.keyframes.retain(|(id, _)| live.contains(id));
    if a.keyframes.len() != before {
        rebuild_sheet(a);
    }
}

fn pseudo_name(p: PseudoElement) -> &'static str {
    match p {
        PseudoElement::None => "",
        PseudoElement::Before => "::before",
        PseudoElement::After => "::after",
    }
}

fn dispatch_events(cx: &mut Cx<'_>, events: Vec<AnimationEvent>) -> JsResult<()> {
    for e in events {
        let alive = host_opt(cx).is_some_and(|h| h.doc.kind(e.node) == NodeKind::Element);
        if !alive {
            continue;
        }
        let transition = e.kind.is_transition();
        let iface = if transition { Iface::TransitionEvent } else { Iface::AnimationEvent };
        let mark = cx.roots_mark();
        let (slot, event) = crate::event::new_event(cx, iface, e.kind.event_type(), true, false)?;
        cx.root(event);
        let init = cx.new_object();
        cx.root(Value::object(init));
        let name = cx.string(&e.name);
        let key = cx.key(if transition { "propertyName" } else { "animationName" });
        cx.create_data_property_or_throw(init, key, name)?;
        let key = cx.key("elapsedTime");
        cx.create_data_property_or_throw(init, key, Value::number(e.elapsed_time))?;
        let pseudo = cx.string(pseudo_name(e.pseudo));
        let key = cx.key("pseudoElement");
        cx.create_data_property_or_throw(init, key, pseudo)?;
        if let Some(o) = event.as_object() {
            cx.set_host_slot(o, 0, Value::object(init));
        }
        crate::event::mark_trusted(cx, slot);
        let result = crate::event::dispatch(cx, slot, TargetKey::Node(e.node));
        cx.reset_roots(mark);
        result?;
    }
    Ok(())
}

// ----- natives (`__featherAnim`) -----

fn pseudo_of(code: i32) -> PseudoElement {
    match code {
        1 => PseudoElement::Before,
        2 => PseudoElement::After,
        _ => PseudoElement::None,
    }
}

fn pseudo_code(p: PseudoElement) -> i32 {
    match p {
        PseudoElement::None => 0,
        PseudoElement::Before => 1,
        PseudoElement::After => 2,
    }
}

fn is_inclusive_ancestor(doc: &feather_dom::Document, a: NodeId, mut n: NodeId) -> bool {
    let mut steps = 0;
    loop {
        if n == a {
            return true;
        }
        steps += 1;
        match doc.parent(n) {
            Some(p) if steps < 1_000_000 => n = p,
            _ => return false,
        }
    }
}

/// One animation as an array: node, pseudo code, kind (0 CSS animation,
/// 1 transition, 2 script), name, script id, start time, current time,
/// paused, duration, delay, iterations, fill, direction, rate, end,
/// progress, iteration.
fn entry(cx: &mut Cx<'_>, i: &feather_style::AnimationInfo) -> Value {
    let node = wrap(cx, i.node);
    let mark = cx.roots_mark();
    cx.root(node);
    let kind = if i.transition {
        1
    } else if i.script.is_some() {
        2
    } else {
        0
    };
    let name = cx.string(&i.name);
    cx.root(name);
    let fill = cx.string(i.fill);
    cx.root(fill);
    let direction = cx.string(i.direction);
    cx.root(direction);
    let opt = |v: Option<f64>| v.map_or(Value::NULL, Value::number);
    let values = [
        node,
        Value::int(pseudo_code(i.pseudo)),
        Value::int(kind),
        name,
        Value::number(i.script.unwrap_or(0) as f64),
        opt(i.start_time),
        Value::number(i.current_time),
        Value::boolean(i.paused),
        Value::number(i.duration),
        Value::number(i.delay),
        Value::number(i.iterations),
        fill,
        direction,
        Value::number(i.rate),
        Value::number(i.end),
        opt(i.progress),
        opt(i.iteration),
    ];
    let array = cx.array_from(&values);
    cx.reset_roots(mark);
    Value::object(array)
}

fn n_load(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    let realm = cx.current_realm();
    cx.eval_script_nested(ANIM_JS, realm)
}

const ANIM_JS: &str = include_str!("anim.js");

/// `list(target, subtree)`: the animations of a document or an element,
/// after styling.
fn n_list(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let target = args.get(cx, 0);
    let subtree = {
        let v = args.get(cx, 1);
        cx.to_boolean(v)
    };
    let Some(target) = node_of(cx, target) else {
        return Ok(Value::object(cx.array_from(&[])));
    };
    let infos = {
        let h = host!(cx);
        crate::cssom::ensure_styles(h);
        let is_doc = h.doc.kind(target) == NodeKind::Document;
        h.animations
            .running()
            .into_iter()
            .filter(|i| {
                if !h.doc.is_connected(i.node) && h.node_document(i.node) != target {
                    return false;
                }
                if is_doc {
                    h.node_document(i.node) == target
                } else if subtree {
                    is_inclusive_ancestor(&h.doc, target, i.node)
                } else {
                    i.node == target && i.pseudo == PseudoElement::None
                }
            })
            .collect::<Vec<_>>()
    };
    let mark = cx.roots_mark();
    let mut out = Vec::with_capacity(infos.len());
    for i in &infos {
        let v = entry(cx, i);
        cx.root(v);
        out.push(v);
    }
    let array = cx.array_from(&out);
    cx.reset_roots(mark);
    Ok(Value::object(array))
}

/// An animation as script names it: node, pseudo-element, kind, name,
/// id.
type KeyArgs = (NodeId, PseudoElement, i32, String, u64);

/// Which animation the arguments `at..at+3` name: node, pseudo code,
/// kind, name or id.
fn key_args(cx: &mut Cx<'_>, args: &Args, at: usize) -> JsResult<Option<KeyArgs>> {
    let node = args.get(cx, at);
    let Some(node) = node_of(cx, node) else {
        return Ok(None);
    };
    let pseudo = {
        let v = args.get(cx, at + 1);
        cx.to_number(v)? as i32
    };
    let kind = {
        let v = args.get(cx, at + 2);
        cx.to_number(v)? as i32
    };
    let v = args.get(cx, at + 3);
    let (name, id) = if kind == 2 {
        (String::new(), cx.to_number(v)? as u64)
    } else {
        (cx.to_rust_string(v)?, 0)
    };
    Ok(Some((node, pseudo_of(pseudo), kind, name, id)))
}

fn matches(i: &feather_style::AnimationInfo, pseudo: PseudoElement, kind: i32, name: &str, id: u64) -> bool {
    i.pseudo == pseudo
        && match kind {
            1 => i.transition && &*i.name == name,
            2 => i.script == Some(id),
            _ => !i.transition && i.script.is_none() && &*i.name == name,
        }
}

/// `info(node, pseudo, kind, name)`: one animation now, or null when it
/// is idle (cancelled, gone).
fn n_info(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let Some((node, pseudo, kind, name, id)) = key_args(cx, &args, 0)? else {
        return Ok(Value::NULL);
    };
    let found = {
        let h = host!(cx);
        h.animations
            .running()
            .into_iter()
            .find(|i| i.node == node && matches(i, pseudo, kind, &name, id))
    };
    Ok(match found {
        Some(i) => entry(cx, &i),
        None => Value::NULL,
    })
}

/// `control(node, pseudo, kind, name, op, value)`: op 0 pause, 1 play,
/// 2 cancel, 3 finish, 4 seek, 5 rate.
fn n_control(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let Some((node, pseudo, kind, name, id)) = key_args(cx, &args, 0)? else {
        return Ok(Value::FALSE);
    };
    let op = {
        let v = args.get(cx, 4);
        cx.to_number(v)? as i32
    };
    let value = {
        let v = args.get(cx, 5);
        cx.to_number(v)?
    };
    let op = match op {
        0 => AnimationControl::Pause,
        1 => AnimationControl::Play,
        2 => AnimationControl::Cancel,
        3 => AnimationControl::Finish,
        4 => AnimationControl::Seek(value),
        _ => AnimationControl::Rate(value),
    };
    let h = host!(cx);
    let which = match kind {
        1 => AnimationKey::Transition(&name),
        2 => AnimationKey::Script(id),
        _ => AnimationKey::Css(&name),
    };
    let done = h.animations.control(node, pseudo, which, op);
    let a = state(h);
    a.epoch += 1;
    if kind == 2 && op == AnimationControl::Cancel {
        let before = a.keyframes.len();
        a.keyframes.retain(|(k, _)| *k != id);
        if a.keyframes.len() != before {
            rebuild_sheet(a);
        }
    }
    Ok(Value::boolean(done))
}

/// `animate(node, pseudo, keyframes, duration, delay, iterations,
/// direction, fill, rate)`: starts a script animation whose keyframes
/// are the body of an `@keyframes` rule; its id (0 if none was made).
fn n_animate(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let node = args.get(cx, 0);
    let Some(node) = node_of(cx, node) else {
        return Ok(Value::int(0));
    };
    let pseudo = {
        let v = args.get(cx, 1);
        pseudo_of(cx.to_number(v)? as i32)
    };
    let body = crate::util::arg_string(cx, &args, 2)?;
    let num = |cx: &mut Cx<'_>, i: usize| -> JsResult<f64> {
        let v = args.get(cx, i);
        cx.to_number(v)
    };
    let duration = num(cx, 3)?;
    let delay = num(cx, 4)?;
    let iterations = num(cx, 5)?;
    let direction = crate::util::arg_string(cx, &args, 6)?;
    let fill = crate::util::arg_string(cx, &args, 7)?;
    let rate = num(cx, 8)?;
    let h = host!(cx);
    crate::cssom::ensure_styles(h);
    if h.anim.as_ref().is_some_and(|a| a.keyframes.len() >= MAX_SCRIPT_KEYFRAMES) {
        return Ok(Value::int(0));
    }
    let timing = ScriptTiming {
        duration,
        delay,
        iterations,
        direction,
        fill,
        rate,
    };
    let made = {
        let a = state(h);
        a.made += 1;
        a.made
    };
    let name = format!("__feather_animate_{made}");
    let id = h.animations.add_script_animation(node, pseudo, &name, &timing);
    let a = state(h);
    a.keyframes.push((id, format!("@keyframes {name} {{ {body} }}")));
    rebuild_sheet(a);
    Ok(Value::number(id as f64))
}

/// `time()`: the timeline's current time (ms).
fn n_time(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    let h = host!(cx);
    if h.animations.time() == 0.0 {
        let now = h.now_ms();
        h.animations.tick(now);
    }
    Ok(Value::number(h.animations.time()))
}

fn n_hook(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let f = args.get(cx, 0);
    let h = host!(cx);
    state(h).hook = f;
    Ok(Value::UNDEFINED)
}

/// `pseudoCode(text)`: 0, 1 or 2 for `null`/'', `::before`, `::after`;
/// -1 for another pseudo-element, -2 for a syntax error.
fn n_pseudo(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let v = args.get(cx, 0);
    if v.is_nullish() {
        return Ok(Value::int(0));
    }
    let s = cx.to_rust_string(v)?;
    Ok(Value::int(match s.to_ascii_lowercase().as_str() {
        "" => 0,
        "::before" | ":before" => 1,
        "::after" | ":after" => 2,
        t if t.starts_with("::") && t.len() > 2 => -1,
        _ => -2,
    }))
}

static NATIVES: &[NativeSpec] = &[
    NativeSpec::function("load", 0, n_load),
    NativeSpec::function("list", 2, n_list),
    NativeSpec::function("info", 4, n_info),
    NativeSpec::function("control", 6, n_control),
    NativeSpec::function("animate", 9, n_animate),
    NativeSpec::function("time", 0, n_time),
    NativeSpec::function("hook", 1, n_hook),
    NativeSpec::function("pseudoCode", 1, n_pseudo),
];

pub(crate) fn install(cx: &mut Cx<'_>) {
    let global = cx.global_object();
    let o = cx.new_object();
    cx.define_functions(o, NATIVES);
    cx.define_value(global, "__featherAnim", Value::object(o), feather_js::ATTR_HIDDEN);
}
