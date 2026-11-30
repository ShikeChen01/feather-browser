//! The animation model: CSS Animations 1 and CSS Transitions 1 over the
//! timing model of Web Animations 1, driven by a clock the host gives.
//!
//! An [`Animations`] is the document timeline and the animations and
//! transitions running on it. It holds nothing for an element that has
//! none, and nothing at all for a page without them. The host owns it,
//! passes it to [`compute_animated`](crate::compute_animated) each time
//! it styles the page, and moves its clock with [`Animations::tick`];
//! style never reads a clock of its own.
//!
//! ```
//! use feather_style::{compute_animated, Animations, Options, SheetRef, Viewport};
//!
//! let document = feather_html::parse_document("<!doctype html><p>Hi</p>");
//! let sheet = feather_css::parse_stylesheet(
//!     "@keyframes fade { from { opacity: 0 } to { opacity: 1 } }
//!      p { animation: fade 1s linear }",
//! );
//! let sheets = [SheetRef::new(&sheet)];
//! let viewport = Viewport::new(800.0, 600.0);
//! let mut animations = Animations::new();
//! let p = feather_style::query_selector(&document, document.root(), "p").unwrap().unwrap();
//!
//! let styles = compute_animated(&document, &sheets, &viewport, &Options::new(), None, &mut animations);
//! assert_eq!(styles.get(p).paint.opacity, 0.0);
//! assert_eq!(animations.next_change(), Some(0.0)); // running: wants frames
//!
//! let tick = animations.tick(250.0);
//! assert_eq!(tick.changed.len(), 1);
//! let styles = compute_animated(&document, &sheets, &viewport, &Options::new(), None, &mut animations);
//! assert_eq!(styles.get(p).paint.opacity, 0.25);
//!
//! animations.tick(2000.0);
//! let styles = compute_animated(&document, &sheets, &viewport, &Options::new(), None, &mut animations);
//! assert_eq!(styles.get(p).paint.opacity, 1.0);
//! assert_eq!(animations.next_change(), None); // finished: idle
//! let events: Vec<_> = animations.take_events().iter().map(|e| e.kind.event_type()).collect();
//! assert_eq!(events, ["animationstart", "animationend"]);
//! ```

use std::collections::HashMap;
use std::sync::Arc;

use feather_dom::NodeId;

use crate::computed::ComputedStyle;
use crate::easing::Easing;
use crate::motion::{AnimationDirection, FillMode};
use crate::properties::PropertyId;

/// Which box of an element an animation runs on.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PseudoElement {
    None,
    Before,
    After,
}

/// The kind of an [`AnimationEvent`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum AnimationEventKind {
    TransitionRun,
    TransitionStart,
    TransitionEnd,
    TransitionCancel,
    AnimationStart,
    AnimationIteration,
    AnimationEnd,
    AnimationCancel,
}

impl AnimationEventKind {
    /// The DOM event type: `transitionrun`, `animationstart`, ...
    pub fn event_type(self) -> &'static str {
        match self {
            AnimationEventKind::TransitionRun => "transitionrun",
            AnimationEventKind::TransitionStart => "transitionstart",
            AnimationEventKind::TransitionEnd => "transitionend",
            AnimationEventKind::TransitionCancel => "transitioncancel",
            AnimationEventKind::AnimationStart => "animationstart",
            AnimationEventKind::AnimationIteration => "animationiteration",
            AnimationEventKind::AnimationEnd => "animationend",
            AnimationEventKind::AnimationCancel => "animationcancel",
        }
    }

    /// True for the `transition*` events (`TransitionEvent`), false for
    /// the `animation*` ones (`AnimationEvent`).
    pub fn is_transition(self) -> bool {
        matches!(
            self,
            AnimationEventKind::TransitionRun
                | AnimationEventKind::TransitionStart
                | AnimationEventKind::TransitionEnd
                | AnimationEventKind::TransitionCancel
        )
    }
}

/// An event for the host to dispatch at `node` (CSS Animations 1
/// section 4.2, CSS Transitions 1 section 6), in the order they
/// happened.
#[derive(Clone, PartialEq, Debug)]
pub struct AnimationEvent {
    pub node: NodeId,
    pub pseudo: PseudoElement,
    pub kind: AnimationEventKind,
    /// `animationName`, or the transition's `propertyName`.
    pub name: Arc<str>,
    /// `elapsedTime`, in seconds.
    pub elapsed_time: f64,
    /// The timeline's time when it happened, in milliseconds.
    pub timeline_time: f64,
}

/// What [`Animations::tick`] found.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tick {
    /// The elements whose animated style may differ at the new time: style
    /// them again (with [`compute_animated`](crate::compute_animated)) if
    /// this is not empty.
    pub changed: Vec<(NodeId, PseudoElement)>,
}

/// What [`Animations::running`] tells about one animation or transition,
/// for `getAnimations()`.
#[derive(Clone, PartialEq, Debug)]
pub struct AnimationInfo {
    pub node: NodeId,
    pub pseudo: PseudoElement,
    /// True for a CSS transition, false for a CSS animation.
    pub transition: bool,
    /// The animation's name or the transition's property (a script
    /// animation's keyframes name).
    pub name: Arc<str>,
    /// When its local time was zero, on the timeline (milliseconds);
    /// `None` while paused.
    pub start_time: Option<f64>,
    /// Its local time now (milliseconds).
    pub current_time: f64,
    pub paused: bool,
    /// A script animation's id ([`Animations::add_script_animation`]).
    pub script: Option<u64>,
    /// The timing: iteration duration, start delay (ms), iteration
    /// count, `fill` and `direction` keywords, playback rate.
    pub duration: f64,
    pub delay: f64,
    pub iterations: f64,
    pub fill: &'static str,
    pub direction: &'static str,
    pub rate: f64,
    /// Where its active interval ends, in local time (ms).
    pub end: f64,
    /// The iteration progress now, if it has an effect.
    pub progress: Option<f64>,
    /// The current iteration (0 based), if it has an effect.
    pub iteration: Option<f64>,
}

/// Which animation of an element [`Animations::control`] acts on.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum AnimationKey<'a> {
    /// A CSS animation, by `animation-name`.
    Css(&'a str),
    /// A CSS transition, by property.
    Transition(&'a str),
    /// A script animation, by id.
    Script(u64),
}

/// What script does to an animation (Web Animations 1 section 4.4).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum AnimationControl {
    Pause,
    Play,
    Cancel,
    /// Seeks to the end (or the start, playing backwards).
    Finish,
    /// Sets its current time (ms).
    Seek(f64),
    /// Sets its playback rate, keeping its current time.
    Rate(f64),
}

/// The timing of a script animation (`Element.animate`'s options).
#[derive(Clone, PartialEq, Debug)]
pub struct ScriptTiming {
    pub duration: f64,
    pub delay: f64,
    pub iterations: f64,
    /// `normal`, `reverse`, `alternate` or `alternate-reverse`.
    pub direction: String,
    /// `none`, `forwards`, `backwards` or `both` (`auto` is `none`).
    pub fill: String,
    pub rate: f64,
}

/// The phase of an animation effect (Web Animations 1 section 4.6.6).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Phase {
    Before,
    Active,
    After,
}

/// The timing of one animation, in milliseconds.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Timing {
    pub duration: f64,
    pub delay: f64,
    pub iterations: f64,
    pub direction: AnimationDirection,
    pub fill: FillMode,
}

/// The timing of an animation evaluated at one local time.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Sample {
    pub phase: Phase,
    /// The current iteration (0 based); infinite after an infinite one.
    pub iteration: f64,
    /// The directed progress in the iteration, `None` without an effect
    /// (outside the active interval with no fill).
    pub progress: Option<f64>,
    /// The active time, when there is one.
    pub active_time: Option<f64>,
}

fn finite_or_zero(value: f64) -> f64 {
    if value.is_finite() { value } else { 0.0 }
}

impl Timing {
    /// The active duration: the iteration duration times the count.
    pub(crate) fn active_duration(&self) -> f64 {
        if self.duration == 0.0 || self.iterations == 0.0 {
            0.0
        } else {
            let value = self.duration * self.iterations;
            if value.is_nan() { 0.0 } else { value }
        }
    }

    fn end_time(&self) -> f64 {
        (self.delay + self.active_duration()).max(0.0)
    }

    /// The local time at which the active phase starts.
    pub(crate) fn before_active(&self) -> f64 {
        self.delay.min(self.end_time()).max(0.0)
    }

    fn active_after(&self) -> f64 {
        (self.delay + self.active_duration())
            .min(self.end_time())
            .max(0.0)
    }

    /// `elapsedTime` at the start of the active interval, in seconds.
    pub(crate) fn interval_start(&self) -> f64 {
        finite_or_zero((-self.delay).min(self.active_duration()).max(0.0) / 1000.0)
    }

    /// `elapsedTime` at its end, in seconds.
    pub(crate) fn interval_end(&self) -> f64 {
        finite_or_zero(
            (self.end_time() - self.delay)
                .min(self.active_duration())
                .max(0.0)
                / 1000.0,
        )
    }

    /// Web Animations 1 sections 4.6 to 4.9, for a playback rate of 1
    /// and an iteration start of 0.
    pub(crate) fn sample(&self, local: f64) -> Sample {
        let active_duration = self.active_duration();
        let phase = if local < self.before_active() {
            Phase::Before
        } else if local >= self.active_after() {
            Phase::After
        } else {
            Phase::Active
        };
        let active_time = match phase {
            Phase::Before => self.fill.backwards().then(|| (local - self.delay).max(0.0)),
            Phase::Active => Some(local - self.delay),
            Phase::After => self
                .fill
                .forwards()
                .then(|| (local - self.delay).min(active_duration).max(0.0)),
        };
        let Some(active) = active_time else {
            return Sample {
                phase,
                iteration: 0.0,
                progress: None,
                active_time: None,
            };
        };
        let overall = if self.duration == 0.0 {
            if phase == Phase::Before {
                0.0
            } else {
                self.iterations
            }
        } else {
            active / self.duration
        };
        let mut simple = if overall.is_infinite() {
            0.0
        } else {
            overall % 1.0
        };
        if simple == 0.0
            && matches!(phase, Phase::Active | Phase::After)
            && active == active_duration
            && self.iterations != 0.0
            && overall != 0.0
        {
            simple = 1.0;
        }
        let iteration = if phase == Phase::After && self.iterations.is_infinite() {
            f64::INFINITY
        } else if simple == 1.0 {
            (overall.floor() - 1.0).max(0.0)
        } else {
            overall.floor()
        };
        let forwards = match self.direction {
            AnimationDirection::Normal => true,
            AnimationDirection::Reverse => false,
            AnimationDirection::Alternate | AnimationDirection::AlternateReverse => {
                let mut d = iteration;
                if self.direction == AnimationDirection::AlternateReverse {
                    d += 1.0;
                }
                d.is_infinite() || d % 2.0 == 0.0
            }
        };
        let progress = if forwards { simple } else { 1.0 - simple };
        Sample {
            phase,
            iteration: if iteration.is_nan() { 0.0 } else { iteration },
            progress: Some(if progress.is_finite() { progress } else { 0.0 }),
            active_time: Some(active),
        }
    }
}

/// A running CSS animation.
#[derive(Clone, Debug)]
pub(crate) struct CssAnimation {
    pub name: Arc<str>,
    /// The timeline time at which its local time was 0.
    pub start: f64,
    /// Its local time while it is paused.
    pub hold: Option<f64>,
    pub timing: Timing,
    /// The animation's `animation-timing-function`: the easing of
    /// keyframes that do not have their own.
    pub easing: Easing,
    /// Phase and iteration when last evaluated; `None` before the first
    /// evaluation (the idle phase, for events).
    pub last: Option<(Phase, f64)>,
    /// The playback rate script set (1 by default).
    pub rate: f64,
    /// Script paused (`Some(true)`) or played (`Some(false)`) it, which
    /// overrides `animation-play-state` from then on.
    pub play_override: Option<bool>,
    /// Script cancelled it: it stays idle while its name stays listed.
    pub cancelled: bool,
    /// A script animation's id (0 for a CSS animation).
    pub id: u64,
}

impl CssAnimation {
    pub(crate) fn local_time(&self, now: f64) -> f64 {
        self.hold.unwrap_or((now - self.start) * self.rate)
    }

    /// Makes its local time `local` at timeline time `now`.
    fn seek(&mut self, now: f64, local: f64) {
        if self.hold.is_some() || self.rate == 0.0 {
            self.hold = Some(local);
        } else {
            self.start = now - local / self.rate;
        }
    }

    fn control(&mut self, now: f64, op: AnimationControl) {
        let end = self.timing.delay + self.timing.active_duration();
        match op {
            AnimationControl::Pause => {
                if self.hold.is_none() {
                    self.hold = Some(self.local_time(now));
                }
                self.play_override = Some(true);
            }
            AnimationControl::Play => {
                self.play_override = Some(false);
                if self.cancelled {
                    self.cancelled = false;
                    self.last = None;
                    self.hold = None;
                    self.start = now;
                    if self.rate < 0.0 {
                        self.seek(now, end);
                    }
                }
                let local = self.local_time(now);
                if let Some(held) = self.hold.take() {
                    self.hold = None;
                    if self.rate != 0.0 {
                        self.start = now - held / self.rate;
                    } else {
                        self.hold = Some(held);
                    }
                }
                // Playing a finished animation starts it over.
                if self.rate > 0.0 && (local >= end || local < 0.0) && end.is_finite() {
                    self.seek(now, 0.0);
                } else if self.rate < 0.0 && (local <= 0.0 || local > end) {
                    self.seek(now, end);
                }
            }
            AnimationControl::Cancel => {
                self.cancelled = true;
                self.last = None;
                self.hold = None;
            }
            AnimationControl::Finish => {
                let target = if self.rate < 0.0 { 0.0 } else { end };
                if target.is_finite() {
                    self.seek(now, target);
                }
            }
            AnimationControl::Seek(local) => {
                if local.is_finite() {
                    self.seek(now, local);
                }
            }
            AnimationControl::Rate(rate) => {
                if rate.is_finite() {
                    let local = self.local_time(now);
                    self.rate = rate;
                    if self.hold.is_some() && self.play_override == Some(true) {
                        return;
                    }
                    self.hold = None;
                    self.seek(now, local);
                }
            }
        }
    }

    fn info(&self, node: NodeId, pseudo: PseudoElement, now: f64) -> AnimationInfo {
        let local = self.local_time(now);
        let sample = self.timing.sample(local);
        AnimationInfo {
            node,
            pseudo,
            transition: false,
            name: self.name.clone(),
            start_time: (self.hold.is_none() && self.rate != 0.0).then_some(self.start),
            current_time: local,
            paused: self.hold.is_some() && self.play_override != Some(false),
            script: (self.id != 0).then_some(self.id),
            duration: self.timing.duration,
            delay: self.timing.delay,
            iterations: self.timing.iterations,
            fill: self.timing.fill.as_css(),
            direction: self.timing.direction.as_css(),
            rate: self.rate,
            end: self.timing.delay + self.timing.active_duration(),
            progress: sample.progress,
            iteration: sample.progress.map(|_| sample.iteration),
        }
    }
}

/// A running CSS transition: the value of `property` goes from `from`'s
/// to `to`'s. The two are whole styles because that is what values are
/// read from; they share every group with the styles they were taken
/// from.
#[derive(Clone, Debug)]
pub(crate) struct CssTransition {
    pub property: PropertyId,
    pub name: Arc<str>,
    pub from: ComputedStyle,
    pub to: ComputedStyle,
    /// CSS Transitions 1 section 3.1: for shortening a reversed
    /// transition.
    pub reversing_start: ComputedStyle,
    pub shortening: f64,
    pub start: f64,
    pub duration: f64,
    pub delay: f64,
    pub easing: Easing,
    pub last: Option<Phase>,
    /// Its local time while script holds it paused.
    pub hold: Option<f64>,
}

impl CssTransition {
    /// Its local time at timeline time `now`.
    pub(crate) fn local_time(&self, now: f64) -> f64 {
        self.hold.unwrap_or(now - self.start)
    }

    fn control(&mut self, now: f64, op: AnimationControl) {
        let end = self.delay + self.duration.max(0.0);
        let seek = |t: &mut CssTransition, local: f64| {
            if t.hold.is_some() {
                t.hold = Some(local);
            } else {
                t.start = now - local;
            }
        };
        match op {
            AnimationControl::Pause => {
                if self.hold.is_none() {
                    self.hold = Some(self.local_time(now));
                }
            }
            AnimationControl::Play => {
                if let Some(held) = self.hold.take() {
                    self.start = now - held;
                }
            }
            AnimationControl::Finish => seek(self, end),
            AnimationControl::Seek(local) if local.is_finite() => seek(self, local),
            _ => {}
        }
    }
    pub(crate) fn timing(&self) -> Timing {
        Timing {
            duration: self.duration,
            delay: self.delay,
            iterations: 1.0,
            direction: AnimationDirection::Normal,
            // A transition shows its start value during its delay.
            fill: FillMode::Backwards,
        }
    }

    /// The eased progress at timeline time `now`, and the phase.
    pub(crate) fn progress(&self, now: f64) -> (Phase, f64) {
        let sample = self.timing().sample(self.local_time(now));
        let progress = sample.progress.unwrap_or(1.0);
        let before = sample.phase == Phase::Before;
        (sample.phase, self.easing.apply(progress, before))
    }
}

/// What one element (or its `::before` or `::after`) has running.
#[derive(Clone, Debug)]
pub(crate) struct ElementAnimations {
    pub node: NodeId,
    pub pseudo: PseudoElement,
    /// The styling pass that last saw the element.
    pub pass: u32,
    pub animations: Vec<CssAnimation>,
    pub transitions: Vec<CssTransition>,
    /// The after-change style of the last style change, kept while the
    /// element has transitions to start from it.
    pub before: Option<ComputedStyle>,
    /// Script animations (`Element.animate`), in the order they were made.
    pub scripted: Vec<CssAnimation>,
}

impl ElementAnimations {
    fn is_empty(&self) -> bool {
        self.animations.is_empty()
            && self.transitions.is_empty()
            && self.before.is_none()
            && self.scripted.is_empty()
    }

    /// The animations that are not cancelled, CSS ones first.
    fn live(&self) -> impl Iterator<Item = &CssAnimation> {
        self.animations.iter().chain(self.scripted.iter()).filter(|a| !a.cancelled)
    }
}

/// The document timeline with the CSS animations and transitions of a
/// document. See the [module documentation](self).
#[derive(Clone, Debug, Default)]
pub struct Animations {
    now: f64,
    pub(crate) elements: HashMap<u64, ElementAnimations>,
    pub(crate) events: Vec<AnimationEvent>,
    pass: u32,
    /// The last script animation id given.
    next_id: u64,
}

/// The key of an element's (or pseudo-element's) entry, as the cascade
/// makes it.
fn element_key(node: NodeId, pseudo: PseudoElement) -> u64 {
    let pseudo = match pseudo {
        PseudoElement::None => crate::selector::Pseudo::None,
        PseudoElement::Before => crate::selector::Pseudo::Before,
        PseudoElement::After => crate::selector::Pseudo::After,
    };
    crate::cascade::pseudo_key(node, pseudo)
}

impl Animations {
    /// An empty timeline at time 0.
    pub fn new() -> Animations {
        Animations::default()
    }

    /// The timeline's current time, in milliseconds.
    pub fn time(&self) -> f64 {
        self.now
    }

    /// Moves the timeline to `now` (milliseconds of the host's clock,
    /// which only goes forward: an earlier time is ignored) and tells
    /// which elements' animated style may have changed since the last
    /// styling. Events are produced by the next styling.
    pub fn tick(&mut self, now: f64) -> Tick {
        if now.is_finite() && now > self.now {
            self.now = now;
        }
        let now = self.now;
        let mut changed = Vec::new();
        for state in self.elements.values() {
            let moving = state.live().any(|animation| {
                let sample = animation.timing.sample(animation.local_time(now));
                let phase_changed = animation.last.map(|(phase, _)| phase) != Some(sample.phase);
                phase_changed || (animation.hold.is_none() && sample.phase == Phase::Active)
            }) || state.transitions.iter().any(|transition| {
                let (phase, _) = transition.progress(now);
                transition.last != Some(phase) || phase == Phase::Active
            });
            if moving {
                changed.push((state.node, state.pseudo));
            }
        }
        changed.sort_unstable_by_key(|(node, pseudo)| (node.get(), *pseudo as u8));
        Tick { changed }
    }

    /// The earliest timeline time at which some animated value changes:
    /// the current time while anything is running, the end of a delay
    /// while something waits, `None` when nothing will change (no
    /// animations, or only paused or finished ones). A host schedules
    /// frames only while this is `Some`.
    pub fn next_change(&self) -> Option<f64> {
        let now = self.now;
        let mut next: Option<f64> = None;
        let mut consider = |time: f64| {
            next = Some(next.map_or(time, |known| known.min(time)));
        };
        for state in self.elements.values() {
            for animation in state.live() {
                let sample = animation.timing.sample(animation.local_time(now));
                if animation.last.map(|(phase, _)| phase) != Some(sample.phase) {
                    consider(now);
                    continue;
                }
                if animation.hold.is_some() || animation.rate == 0.0 {
                    continue;
                }
                match sample.phase {
                    Phase::Active => consider(now),
                    Phase::Before if animation.rate == 1.0 => {
                        consider(animation.start + animation.timing.before_active())
                    }
                    Phase::Before if animation.rate > 0.0 => consider(now),
                    Phase::After if animation.rate < 0.0 => consider(now),
                    Phase::Before | Phase::After => {}
                }
            }
            for transition in &state.transitions {
                let (phase, _) = transition.progress(now);
                if transition.hold.is_some() && transition.last == Some(phase) {
                    continue;
                }
                match phase {
                    _ if transition.last != Some(phase) => consider(now),
                    Phase::Active | Phase::After => consider(now),
                    Phase::Before => consider(transition.start + transition.delay.max(0.0)),
                }
            }
        }
        next.map(|time| time.max(now))
    }

    /// True if nothing is running or waiting: [`Self::next_change`] is
    /// `None`.
    pub fn is_idle(&self) -> bool {
        self.next_change().is_none()
    }

    /// The events since the last call, oldest first.
    pub fn take_events(&mut self) -> Vec<AnimationEvent> {
        std::mem::take(&mut self.events)
    }

    /// Every animation and transition there is, for `getAnimations()`:
    /// by element in document order, animations before transitions.
    pub fn running(&self) -> Vec<AnimationInfo> {
        let mut out = Vec::new();
        let mut states: Vec<&ElementAnimations> = self.elements.values().collect();
        states.sort_unstable_by_key(|state| (state.node.get(), state.pseudo as u8));
        for state in states {
            for animation in state.animations.iter().filter(|a| !a.cancelled) {
                out.push(animation.info(state.node, state.pseudo, self.now));
            }
            for transition in &state.transitions {
                let timing = transition.timing();
                let local = transition.local_time(self.now);
                let sample = timing.sample(local);
                out.push(AnimationInfo {
                    node: state.node,
                    pseudo: state.pseudo,
                    transition: true,
                    name: transition.name.clone(),
                    start_time: transition.hold.is_none().then_some(transition.start),
                    current_time: local,
                    paused: transition.hold.is_some(),
                    script: None,
                    duration: transition.duration,
                    delay: transition.delay,
                    iterations: 1.0,
                    fill: timing.fill.as_css(),
                    direction: timing.direction.as_css(),
                    rate: 1.0,
                    end: transition.delay + transition.duration.max(0.0),
                    progress: sample.progress,
                    iteration: sample.progress.map(|_| sample.iteration),
                });
            }
            for animation in state.scripted.iter().filter(|a| !a.cancelled) {
                out.push(animation.info(state.node, state.pseudo, self.now));
            }
        }
        out
    }

    /// Starts a script animation (`Element.animate`) of `node` on the
    /// keyframes rule named `keyframes` (which the host puts in a sheet
    /// it styles with); returns its id. It runs until cancelled or until
    /// the element leaves the document.
    pub fn add_script_animation(
        &mut self,
        node: NodeId,
        pseudo: PseudoElement,
        keyframes: &str,
        timing: &ScriptTiming,
    ) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        let now = self.now;
        let rate = if timing.rate.is_finite() { timing.rate } else { 1.0 };
        let mut animation = CssAnimation {
            name: Arc::from(keyframes),
            start: now,
            hold: None,
            timing: Timing {
                duration: finite_or_zero(timing.duration).max(0.0),
                delay: finite_or_zero(timing.delay),
                iterations: if timing.iterations.is_nan() { 1.0 } else { timing.iterations.max(0.0) },
                direction: AnimationDirection::from_css(&timing.direction)
                    .unwrap_or(AnimationDirection::Normal),
                fill: FillMode::from_css(&timing.fill).unwrap_or(FillMode::None),
            },
            easing: Easing::Linear,
            last: None,
            rate,
            play_override: None,
            cancelled: false,
            id,
        };
        if rate < 0.0 {
            let end = animation.timing.delay + animation.timing.active_duration();
            if end.is_finite() {
                animation.seek(now, end);
            }
        }
        let key = element_key(node, pseudo);
        let pass = self.pass;
        let state = self.elements.entry(key).or_insert_with(|| ElementAnimations {
            node,
            pseudo,
            pass,
            animations: Vec::new(),
            transitions: Vec::new(),
            before: None,
            scripted: Vec::new(),
        });
        state.scripted.push(animation);
        id
    }

    /// Pauses, plays, cancels, finishes, seeks or changes the rate of an
    /// animation of `node` (Web Animations 1 section 4.4); false if it
    /// has no such animation. A cancelled script animation is gone; a
    /// cancelled CSS animation stays idle until its name is listed anew;
    /// a cancelled transition is gone. The change shows at the next
    /// styling.
    pub fn control(
        &mut self,
        node: NodeId,
        pseudo: PseudoElement,
        which: AnimationKey<'_>,
        op: AnimationControl,
    ) -> bool {
        let now = self.now;
        let key = element_key(node, pseudo);
        let Some(state) = self.elements.get_mut(&key) else {
            return false;
        };
        let mut event = None;
        let found = match which {
            AnimationKey::Css(name) => match state.animations.iter_mut().find(|a| &*a.name == name) {
                Some(animation) => {
                    if op == AnimationControl::Cancel
                        && !animation.cancelled
                        && matches!(animation.last, Some((Phase::Before | Phase::Active, _)))
                    {
                        let sample = animation.timing.sample(animation.local_time(now));
                        event = Some((
                            AnimationEventKind::AnimationCancel,
                            animation.name.clone(),
                            sample.active_time.unwrap_or(0.0) / 1000.0,
                        ));
                    }
                    animation.control(now, op);
                    true
                }
                None => false,
            },
            AnimationKey::Script(id) => match state.scripted.iter().position(|a| a.id == id) {
                Some(index) => {
                    if op == AnimationControl::Cancel {
                        state.scripted.remove(index);
                    } else {
                        state.scripted[index].control(now, op);
                    }
                    true
                }
                None => false,
            },
            AnimationKey::Transition(name) => {
                match state.transitions.iter().position(|t| &*t.name == name) {
                    Some(index) => {
                        if op == AnimationControl::Cancel {
                            let gone = state.transitions.remove(index);
                            if gone.last != Some(Phase::After) {
                                let elapsed = (gone.local_time(now) - gone.delay)
                                    .clamp(0.0, gone.duration.max(0.0));
                                event = Some((
                                    AnimationEventKind::TransitionCancel,
                                    gone.name.clone(),
                                    elapsed / 1000.0,
                                ));
                            }
                        } else {
                            state.transitions[index].control(now, op);
                        }
                        true
                    }
                    None => false,
                }
            }
        };
        let (node, pseudo) = (state.node, state.pseudo);
        if let Some((kind, name, elapsed)) = event {
            self.push_event(node, pseudo, kind, &name, elapsed);
        }
        found
    }

    /// Bytes held, roughly: the table and what its entries own (the styles
    /// they keep are shared with the page's).
    pub fn memory(&self) -> usize {
        let entry = std::mem::size_of::<(u64, ElementAnimations)>() + 8;
        self.elements.capacity() * entry
            + self
                .elements
                .values()
                .map(|state| {
                    state.animations.capacity() * std::mem::size_of::<CssAnimation>()
                        + state.transitions.capacity() * std::mem::size_of::<CssTransition>()
                })
                .sum::<usize>()
            + self.events.capacity() * std::mem::size_of::<AnimationEvent>()
    }

    // ----- for the cascade -----

    pub(crate) fn now(&self) -> f64 {
        self.now
    }

    pub(crate) fn has(&self, key: u64) -> bool {
        !self.elements.is_empty() && self.elements.contains_key(&key)
    }

    /// Starts a styling pass.
    pub(crate) fn begin_pass(&mut self) {
        self.pass = self.pass.wrapping_add(1);
    }

    /// The state of an element, made if it has none, marked as seen.
    pub(crate) fn state(
        &mut self,
        key: u64,
        node: NodeId,
        pseudo: PseudoElement,
    ) -> &mut ElementAnimations {
        let pass = self.pass;
        let state = self
            .elements
            .entry(key)
            .or_insert_with(|| ElementAnimations {
                node,
                pseudo,
                pass,
                animations: Vec::new(),
                transitions: Vec::new(),
                before: None,
                scripted: Vec::new(),
            });
        state.pass = pass;
        state
    }

    pub(crate) fn push_event(
        &mut self,
        node: NodeId,
        pseudo: PseudoElement,
        kind: AnimationEventKind,
        name: &Arc<str>,
        elapsed_time: f64,
    ) {
        self.events.push(AnimationEvent {
            node,
            pseudo,
            kind,
            name: name.clone(),
            elapsed_time: finite_or_zero(elapsed_time),
            timeline_time: self.now,
        });
    }

    /// Ends a styling pass: what the pass did not see (removed from the
    /// document, or no longer generated) is cancelled; empty states go.
    pub(crate) fn end_pass(&mut self) {
        let pass = self.pass;
        let now = self.now;
        let mut cancelled = Vec::new();
        self.elements.retain(|_, state| {
            if state.pass == pass {
                return !state.is_empty();
            }
            for animation in state.animations.iter().filter(|a| !a.cancelled) {
                if matches!(animation.last, Some((Phase::Before | Phase::Active, _))) {
                    let sample = animation.timing.sample(animation.local_time(now));
                    cancelled.push((
                        state.node,
                        state.pseudo,
                        AnimationEventKind::AnimationCancel,
                        animation.name.clone(),
                        sample.active_time.unwrap_or(0.0) / 1000.0,
                    ));
                }
            }
            for transition in &state.transitions {
                if transition.last != Some(Phase::After) {
                    let elapsed = (transition.local_time(now) - transition.delay)
                        .clamp(0.0, transition.duration.max(0.0));
                    cancelled.push((
                        state.node,
                        state.pseudo,
                        AnimationEventKind::TransitionCancel,
                        transition.name.clone(),
                        elapsed / 1000.0,
                    ));
                }
            }
            false
        });
        for (node, pseudo, kind, name, elapsed) in cancelled {
            self.push_event(node, pseudo, kind, &name, elapsed);
        }
        if self.elements.is_empty() && self.elements.capacity() > 0 {
            // Nothing animates any more: hold nothing.
            self.elements = HashMap::new();
        }
    }
}

/// The events a CSS animation fires going from phase and iteration `last`
/// (`None`: just created) to `sample` (CSS Animations 2 section 4.2).
pub(crate) fn animation_events(
    timing: &Timing,
    last: Option<(Phase, f64)>,
    sample: &Sample,
    out: &mut Vec<(AnimationEventKind, f64)>,
) {
    use AnimationEventKind::{
        AnimationEnd as End, AnimationIteration as Iteration, AnimationStart as Start,
    };
    let (start, end) = (timing.interval_start(), timing.interval_end());
    let previous = last.map(|(phase, _)| phase);
    match (previous, sample.phase) {
        (None | Some(Phase::Before), Phase::Active) => out.push((Start, start)),
        (None | Some(Phase::Before), Phase::After) => {
            out.push((Start, start));
            out.push((End, end));
        }
        (Some(Phase::Active), Phase::Before) => out.push((End, start)),
        (Some(Phase::Active), Phase::Active) => {
            if let Some((_, iteration)) = last
                && iteration != sample.iteration
            {
                out.push((Iteration, sample.iteration * timing.duration / 1000.0));
            }
        }
        (Some(Phase::Active), Phase::After) => out.push((End, end)),
        (Some(Phase::After), Phase::Active) => out.push((Start, end)),
        (Some(Phase::After), Phase::Before) => {
            out.push((Start, end));
            out.push((End, start));
        }
        _ => {}
    }
}

/// The same for a transition (CSS Transitions 1 section 6.1).
pub(crate) fn transition_events(
    timing: &Timing,
    last: Option<Phase>,
    phase: Phase,
    out: &mut Vec<(AnimationEventKind, f64)>,
) {
    use AnimationEventKind::{
        TransitionEnd as End, TransitionRun as Run, TransitionStart as Start,
    };
    let (start, end) = (timing.interval_start(), timing.interval_end());
    if last.is_none() {
        out.push((Run, start));
    }
    match (last, phase) {
        (None | Some(Phase::Before), Phase::Active) => out.push((Start, start)),
        (None | Some(Phase::Before), Phase::After) => {
            out.push((Start, start));
            out.push((End, end));
        }
        (Some(Phase::Active), Phase::After) => out.push((End, end)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timing(duration: f64, delay: f64, iterations: f64) -> Timing {
        Timing {
            duration,
            delay,
            iterations,
            direction: AnimationDirection::Normal,
            fill: FillMode::None,
        }
    }

    #[test]
    fn phases_and_progress() {
        let t = timing(1000.0, 500.0, 2.0);
        assert_eq!(t.sample(0.0).phase, Phase::Before);
        assert_eq!(t.sample(0.0).progress, None);
        let s = t.sample(750.0);
        assert_eq!(
            (s.phase, s.iteration, s.progress),
            (Phase::Active, 0.0, Some(0.25))
        );
        let s = t.sample(1750.0);
        assert_eq!(
            (s.phase, s.iteration, s.progress),
            (Phase::Active, 1.0, Some(0.25))
        );
        assert_eq!(t.sample(2500.0).phase, Phase::After);
        assert_eq!(t.sample(2500.0).progress, None);
        let filled = Timing {
            fill: FillMode::Both,
            ..t
        };
        assert_eq!(filled.sample(0.0).progress, Some(0.0));
        // The end of the last iteration shows its end, not its start.
        assert_eq!(filled.sample(9000.0).progress, Some(1.0));
        assert_eq!(filled.sample(9000.0).iteration, 1.0);
    }

    #[test]
    fn directions() {
        let mut t = timing(1000.0, 0.0, 4.0);
        t.direction = AnimationDirection::Alternate;
        assert_eq!(t.sample(250.0).progress, Some(0.25));
        assert_eq!(t.sample(1250.0).progress, Some(0.75));
        t.direction = AnimationDirection::AlternateReverse;
        assert_eq!(t.sample(250.0).progress, Some(0.75));
        t.direction = AnimationDirection::Reverse;
        assert_eq!(t.sample(1250.0).progress, Some(0.75));
    }

    #[test]
    fn negative_delays_and_zero_durations() {
        let t = timing(1000.0, -250.0, 1.0);
        assert_eq!(t.sample(0.0).progress, Some(0.25));
        assert_eq!(t.interval_start(), 0.25);
        let zero = Timing {
            fill: FillMode::Forwards,
            ..timing(0.0, 0.0, 3.0)
        };
        let s = zero.sample(0.0);
        assert_eq!(s.phase, Phase::After);
        assert_eq!(s.progress, Some(1.0));
        // Huge numbers stay finite.
        let huge = timing(1000.0, -1e19, f64::INFINITY);
        assert_eq!(huge.sample(0.0).phase, Phase::Active);
        assert!(huge.sample(0.0).progress.is_some_and(f64::is_finite));
    }

    #[test]
    fn event_sequences() {
        let t = timing(1000.0, 0.0, 2.0);
        let mut out = Vec::new();
        animation_events(&t, None, &t.sample(0.0), &mut out);
        animation_events(&t, Some((Phase::Active, 0.0)), &t.sample(1500.0), &mut out);
        animation_events(&t, Some((Phase::Active, 1.0)), &t.sample(5000.0), &mut out);
        let kinds: Vec<_> = out.iter().map(|e| e.0.event_type()).collect();
        assert_eq!(
            kinds,
            ["animationstart", "animationiteration", "animationend"]
        );
        assert_eq!(out[1].1, 1.0);
        assert_eq!(out[2].1, 2.0);
        let mut out = Vec::new();
        let delayed = timing(1000.0, 500.0, 1.0);
        transition_events(&delayed, None, delayed.sample(0.0).phase, &mut out);
        transition_events(
            &delayed,
            Some(Phase::Before),
            delayed.sample(600.0).phase,
            &mut out,
        );
        let kinds: Vec<_> = out.iter().map(|e| e.0.event_type()).collect();
        assert_eq!(kinds, ["transitionrun", "transitionstart"]);
    }
}
