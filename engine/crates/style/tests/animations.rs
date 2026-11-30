//! CSS Animations 1 and CSS Transitions 1: `@keyframes`, the
//! `animation-*` and `transition-*` properties, and the timeline.

mod common;

use common::*;
use feather_dom::{Document, NodeId};
use feather_style::{
    AnimationEventKind, Animations, ComputedStyle, LengthPercentage, Options, SheetRef, Styles,
    Viewport, compute_animated, query_selector, serialize_motion,
};

struct Anim {
    doc: Document,
    sheets: Vec<feather_css::Stylesheet>,
    timeline: Animations,
    styles: Styles,
}

fn style_all(
    doc: &Document,
    sheets: &[feather_css::Stylesheet],
    timeline: &mut Animations,
) -> Styles {
    let refs: Vec<SheetRef> = sheets.iter().map(SheetRef::new).collect();
    compute_animated(
        doc,
        &refs,
        &Viewport::new(800.0, 600.0),
        &Options::new(),
        None,
        timeline,
    )
}

impl Anim {
    fn new(html: &str, css: &str) -> Anim {
        let doc = feather_html::parse_document(&format!("<!doctype html>{html}"));
        let sheets = vec![feather_css::parse_stylesheet(css)];
        let mut timeline = Animations::new();
        let styles = style_all(&doc, &sheets, &mut timeline);
        Anim {
            doc,
            sheets,
            timeline,
            styles,
        }
    }

    fn restyle(&mut self) {
        self.styles = style_all(&self.doc, &self.sheets, &mut self.timeline);
    }

    fn at(&mut self, ms: f64) {
        self.timeline.tick(ms);
        self.restyle();
    }

    fn set_css(&mut self, css: &str) {
        self.sheets = vec![feather_css::parse_stylesheet(css)];
        self.restyle();
    }

    fn node(&self, selector: &str) -> NodeId {
        query_selector(&self.doc, self.doc.root(), selector)
            .unwrap()
            .unwrap()
    }

    fn style(&self, selector: &str) -> &ComputedStyle {
        self.styles.get(self.node(selector))
    }

    fn opacity(&self, selector: &str) -> f32 {
        self.style(selector).paint.opacity
    }

    fn events(&mut self) -> Vec<(&'static str, String, f64)> {
        self.timeline
            .take_events()
            .into_iter()
            .map(|e| (e.kind.event_type(), e.name.to_string(), e.elapsed_time))
            .collect()
    }
}

#[test]
fn longhands_parse_and_serialize() {
    let page = page(
        "<p>x</p>",
        "p { transition: opacity .5s ease-in 1s, width 200ms steps(4, jump-end);
             animation: 2s cubic-bezier(.1,.7,1,.1) -1s infinite alternate both paused spin }",
    );
    let p = page.style("p");
    let get = |name| serialize_motion(p, name).unwrap();
    assert_eq!(get("transition-property"), "opacity, width");
    assert_eq!(get("transition-duration"), "0.5s, 0.2s");
    assert_eq!(get("transition-timing-function"), "ease-in, steps(4)");
    assert_eq!(get("transition-delay"), "1s, 0s");
    assert_eq!(get("animation-name"), "spin");
    assert_eq!(get("animation-duration"), "2s");
    assert_eq!(
        get("animation-timing-function"),
        "cubic-bezier(0.1, 0.7, 1, 0.1)"
    );
    assert_eq!(get("animation-delay"), "-1s");
    assert_eq!(get("animation-iteration-count"), "infinite");
    assert_eq!(get("animation-direction"), "alternate");
    assert_eq!(get("animation-fill-mode"), "both");
    assert_eq!(get("animation-play-state"), "paused");
    let initial = page.style("html");
    assert_eq!(
        serialize_motion(initial, "transition").unwrap(),
        "all 0s ease 0s"
    );
    assert_eq!(serialize_motion(initial, "animation-name").unwrap(), "none");
}

#[test]
fn invalid_values_are_dropped() {
    let page = page(
        "<p>x</p>",
        "p { transition-duration: 2s; transition-duration: -1s;
             animation-iteration-count: 3; animation-iteration-count: -1;
             transition-timing-function: cubic-bezier(2, 0, 0, 1) }",
    );
    let p = page.style("p");
    assert_eq!(serialize_motion(p, "transition-duration").unwrap(), "2s");
    assert_eq!(
        serialize_motion(p, "animation-iteration-count").unwrap(),
        "3"
    );
    assert_eq!(
        serialize_motion(p, "transition-timing-function").unwrap(),
        "ease"
    );
}

#[test]
fn a_static_page_has_no_animation_state() {
    let mut anim = Anim::new(
        "<p>x</p><div>y</div>",
        "p { color: red } div { opacity: .5 }",
    );
    assert_eq!(anim.timeline.next_change(), None);
    assert!(anim.timeline.running().is_empty());
    anim.at(1000.0);
    assert_eq!(anim.timeline.memory(), 0);
    assert!(anim.events().is_empty());
}

#[test]
fn keyframes_run_on_the_timeline() {
    let mut anim = Anim::new(
        "<p>x</p>",
        "@keyframes fade { from { opacity: 0 } 50% { opacity: .2 } to { opacity: 1 } }
         p { animation: fade 1s linear 2 }",
    );
    assert_eq!(anim.opacity("p"), 0.0);
    anim.at(250.0);
    assert!(close(anim.opacity("p"), 0.1));
    anim.at(750.0);
    assert!(close(anim.opacity("p"), 0.6));
    anim.at(1250.0);
    assert!(close(anim.opacity("p"), 0.1));
    anim.at(5000.0);
    assert_eq!(
        anim.opacity("p"),
        1.0,
        "no fill: back to the underlying value"
    );
    let events = anim.events();
    let kinds: Vec<_> = events.iter().map(|e| e.0).collect();
    assert_eq!(
        kinds,
        ["animationstart", "animationiteration", "animationend"]
    );
    assert_eq!(events[2].2, 2.0);
    assert_eq!(anim.timeline.next_change(), None);
}

#[test]
fn missing_keyframes_use_the_underlying_value_and_fill_modes_hold() {
    let mut anim = Anim::new(
        "<p>x</p>",
        "@keyframes grow { to { width: 200px } }
         p { width: 100px; animation: grow 1s linear 1s both }",
    );
    // The delay, filled backwards: the start value.
    assert_close(px(&anim.style("p").size.width), 100.0);
    anim.at(1500.0);
    assert_close(px(&anim.style("p").size.width), 150.0);
    anim.at(3000.0);
    assert_close(px(&anim.style("p").size.width), 200.0);
}

fn px(size: &feather_style::Size) -> f32 {
    match size {
        feather_style::Size::Px(value) => *value,
        other => panic!("{other:?} is not a length"),
    }
}

#[test]
fn animated_font_size_drives_em() {
    let anim = Anim::new(
        "<p>x</p>",
        "@keyframes big { from, to { font-size: 40px } }
         p { font-size: 10px; margin-left: 1em; animation: big 1s paused }",
    );
    let p = anim.style("p");
    assert_eq!(p.font.size, 40.0);
    assert_eq!(p.margin.left, LengthPercentage::Px(40.0).into());
}

#[test]
fn important_declarations_beat_animations() {
    let anim = Anim::new(
        "<p>x</p><div>y</div>",
        "@keyframes c { from, to { color: red } }
         p { color: green !important; animation: c 1s }
         div { color: green; animation: c 1s }",
    );
    assert_eq!(anim.style("p").color(), GREEN);
    assert_eq!(anim.style("div").color(), RED);
}

#[test]
fn keyframes_ignore_important_and_animation_properties() {
    let anim = Anim::new(
        "<p>x</p>",
        "@keyframes k { from { color: red !important; animation-name: none } to { color: blue } }
         p { color: green; animation: k 10s paused }",
    );
    // `from` has no usable color: the underlying green is the start.
    assert_eq!(anim.style("p").color(), GREEN);
    assert_eq!(
        serialize_motion(anim.style("p"), "animation-name").unwrap(),
        "k"
    );
}

#[test]
fn the_last_keyframes_rule_of_a_name_wins() {
    let anim = Anim::new(
        "<p>x</p>",
        "@keyframes k { from, to { color: red } }
         @keyframes k { from, to { color: blue } }
         p { animation: k 1s paused }",
    );
    assert_eq!(anim.style("p").color(), BLUE);
}

#[test]
fn per_keyframe_easing_and_steps() {
    let mut anim = Anim::new(
        "<p>x</p>",
        "@keyframes k { from { opacity: 0; animation-timing-function: steps(2, end) } to { opacity: 1 } }
         p { animation: k 1s linear }",
    );
    anim.at(400.0);
    assert_eq!(anim.opacity("p"), 0.0);
    anim.at(600.0);
    assert_eq!(anim.opacity("p"), 0.5);
}

#[test]
fn negative_delays_and_paused_animations() {
    let mut anim = Anim::new(
        "<p>x</p>",
        "@keyframes k { from { opacity: 0 } to { opacity: 1 } }
         p { animation: k 100s linear -50s paused }",
    );
    assert!(close(anim.opacity("p"), 0.5));
    anim.at(10_000.0);
    assert!(close(anim.opacity("p"), 0.5), "paused");
    assert_eq!(anim.timeline.next_change(), None, "paused: idle");
}

#[test]
fn inherited_values_follow_the_animation() {
    let mut anim = Anim::new(
        "<div><p>x</p></div>",
        "@keyframes c { from { color: rgb(0, 0, 0) } to { color: rgb(200, 0, 0) } }
         div { animation: c 1s linear }",
    );
    anim.at(500.0);
    assert_eq!(anim.style("p").color(), feather_style::Rgba::rgb(100, 0, 0));
}

#[test]
fn pseudo_elements_animate() {
    let anim = Anim::new(
        "<p>x</p>",
        "@keyframes w { from, to { width: 30px } }
         p::after { content: ''; display: block; animation: w 1s paused }",
    );
    let p = anim.node("p");
    let after = anim.styles.after(p).expect("::after");
    assert_close(px(&after.size.width), 30.0);
}

#[test]
fn display_none_stops_animations() {
    let mut anim = Anim::new(
        "<div><p>x</p></div>",
        "@keyframes k { from { opacity: 0 } to { opacity: 1 } }
         p { animation: k 1s }",
    );
    assert_eq!(anim.timeline.running().len(), 1);
    anim.events();
    anim.set_css(
        "@keyframes k { from { opacity: 0 } to { opacity: 1 } }
         p { animation: k 1s } div { display: none }",
    );
    assert!(anim.timeline.running().is_empty());
    let kinds: Vec<_> = anim.events().iter().map(|e| e.0).collect();
    assert_eq!(kinds, ["animationcancel"]);
}

#[test]
fn transitions_start_on_style_changes() {
    let mut anim = Anim::new(
        "<p>x</p>",
        "p { opacity: 0; transition: opacity 1s linear }",
    );
    assert_eq!(anim.opacity("p"), 0.0);
    assert_eq!(
        anim.timeline.next_change(),
        None,
        "nothing runs until a change"
    );
    anim.at(100.0);
    anim.set_css("p { opacity: 1; transition: opacity 1s linear }");
    assert_eq!(anim.opacity("p"), 0.0, "starts at the old value");
    anim.at(600.0);
    assert!(close(anim.opacity("p"), 0.5));
    anim.at(1100.0);
    assert_eq!(anim.opacity("p"), 1.0);
    let kinds: Vec<_> = anim.events().iter().map(|e| e.0).collect();
    assert_eq!(kinds, ["transitionrun", "transitionstart", "transitionend"]);
    assert_eq!(anim.timeline.next_change(), None);
}

#[test]
fn reversed_transitions_are_shortened() {
    let css = |opacity: f32| format!("p {{ opacity: {opacity}; transition: opacity 1s linear }}");
    let mut anim = Anim::new("<p>x</p>", &css(0.0));
    anim.set_css(&css(1.0));
    anim.at(250.0);
    assert!(close(anim.opacity("p"), 0.25));
    anim.set_css(&css(0.0));
    let kinds: Vec<_> = anim.events().iter().map(|e| e.0).collect();
    assert_eq!(
        kinds,
        [
            "transitionrun",
            "transitionstart",
            "transitioncancel",
            "transitionrun",
            "transitionstart"
        ]
    );
    // Back from 0.25 to 0 in a quarter of the time.
    anim.at(375.0);
    assert!(close(anim.opacity("p"), 0.125), "{}", anim.opacity("p"));
    anim.at(500.0);
    assert_eq!(anim.opacity("p"), 0.0);
}

#[test]
fn transitions_wait_their_delay_and_respect_the_property_list() {
    let css = |width: u32| {
        format!("p {{ width: {width}px; color: rgb(0,0,{width}); transition: width 1s linear 1s }}")
    };
    let mut anim = Anim::new("<p>x</p>", &css(100));
    anim.set_css(&css(200));
    assert_close(px(&anim.style("p").size.width), 100.0);
    assert_eq!(
        anim.style("p").color(),
        feather_style::Rgba::rgb(0, 0, 200),
        "not listed"
    );
    assert_eq!(
        anim.timeline.next_change(),
        Some(1000.0),
        "waits for the delay"
    );
    anim.at(1500.0);
    assert_close(px(&anim.style("p").size.width), 150.0);
}

#[test]
fn discrete_properties_do_not_transition_without_allow_discrete() {
    let css = |display: &str, behavior: &str| {
        format!("p {{ float: {display}; transition: all 1s {behavior} }}")
    };
    let mut anim = Anim::new("<p>x</p>", &css("left", ""));
    anim.set_css(&css("right", ""));
    assert!(anim.timeline.running().is_empty());
    let mut anim = Anim::new("<p>x</p>", &css("left", "allow-discrete"));
    anim.set_css(&css("right", "allow-discrete"));
    assert_eq!(anim.timeline.running().len(), 1);
    assert_eq!(anim.style("p").layout.float, feather_style::Float::Left);
    anim.at(600.0);
    assert_eq!(anim.style("p").layout.float, feather_style::Float::Right);
}

#[test]
fn removed_elements_cancel() {
    let mut anim = Anim::new(
        "<p>x</p>",
        "@keyframes k { from { opacity: 0 } to { opacity: 1 } }
         p { animation: k 1s }",
    );
    anim.events();
    anim.set_css("p { }");
    let events = anim.timeline.take_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, AnimationEventKind::AnimationCancel);
    assert_eq!(anim.timeline.memory(), 0);
}

#[test]
fn script_controls_css_animations() {
    use feather_style::{AnimationControl, AnimationKey, PseudoElement};
    let mut a = Anim::new(
        "<p>x</p>",
        "@keyframes fade { from { opacity: 0 } to { opacity: 1 } } p { animation: fade 1000ms linear }",
    );
    let p = a.node("p");
    a.at(250.0);
    assert!((a.opacity("p") - 0.25).abs() < 1e-4);
    // Paused by script: it stays paused although the style says running.
    assert!(a.timeline.control(p, PseudoElement::None, AnimationKey::Css("fade"), AnimationControl::Pause));
    a.at(500.0);
    assert!((a.opacity("p") - 0.25).abs() < 1e-4);
    assert!(a.timeline.running()[0].paused);
    // Seeked, played at double rate.
    a.timeline.control(p, PseudoElement::None, AnimationKey::Css("fade"), AnimationControl::Seek(400.0));
    a.timeline.control(p, PseudoElement::None, AnimationKey::Css("fade"), AnimationControl::Play);
    a.timeline.control(p, PseudoElement::None, AnimationKey::Css("fade"), AnimationControl::Rate(2.0));
    a.at(600.0);
    assert!((a.opacity("p") - 0.6).abs() < 1e-3, "{}", a.opacity("p"));
    a.events();
    // Cancelled: no effect, a cancel event, and it is not listed.
    a.timeline.control(p, PseudoElement::None, AnimationKey::Css("fade"), AnimationControl::Cancel);
    a.restyle();
    assert_eq!(a.opacity("p"), 1.0);
    assert!(a.timeline.running().is_empty());
    let events = a.events();
    assert_eq!(events.first().map(|e| e.0), Some("animationcancel"));
    assert!(!a.timeline.control(p, PseudoElement::None, AnimationKey::Css("other"), AnimationControl::Pause));
}

#[test]
fn script_animations_run_on_named_keyframes() {
    use feather_style::{AnimationControl, AnimationKey, PseudoElement, ScriptTiming};
    let mut a = Anim::new(
        "<p>x</p>",
        "@keyframes __s { from { opacity: 0 } to { opacity: 1 } }",
    );
    let p = a.node("p");
    a.at(100.0);
    let timing = ScriptTiming {
        duration: 1000.0,
        delay: 0.0,
        iterations: 1.0,
        direction: "normal".into(),
        fill: "none".into(),
        rate: 1.0,
    };
    let id = a.timeline.add_script_animation(p, PseudoElement::None, "__s", &timing);
    a.at(600.0);
    assert!((a.opacity("p") - 0.5).abs() < 1e-4);
    let info = &a.timeline.running()[0];
    assert_eq!(info.script, Some(id));
    assert_eq!(info.end, 1000.0);
    // Script animations fire no CSS events.
    assert!(a.events().is_empty());
    a.timeline.control(p, PseudoElement::None, AnimationKey::Script(id), AnimationControl::Finish);
    a.restyle();
    assert_eq!(a.opacity("p"), 1.0);
    a.timeline.control(p, PseudoElement::None, AnimationKey::Script(id), AnimationControl::Cancel);
    assert!(a.timeline.running().is_empty());
}
