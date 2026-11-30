//! The animation and transition origins of the cascade (CSS Cascade 5,
//! section 6.1): what [`Animations`] says an element's animated values
//! are, computed and written into its style while the cascade makes it,
//! so that descendants inherit them.
//!
//! Three steps, from [`Engine::cascade`]: [`Engine::prepare_animations`]
//! once the element's `animation-*` values are known (starts, updates and
//! cancels its CSS animations, and samples their timing);
//! [`Engine::apply_animations`] twice, for `font-size` before the lengths
//! that depend on it and for everything else at the end; and
//! [`Engine::run_transitions`] on the result, which is the after-change
//! style of CSS Transitions 1.

use std::sync::Arc;

use super::*;
use crate::animation::{
    AnimationEventKind, Animations, CssAnimation, CssTransition, Phase, PseudoElement, Timing,
    animation_events, transition_events,
};
use crate::easing::Easing;
use crate::interpolate::Mix;
use crate::motion::{Motion, PlayState, TransitionBehavior, TransitionProperty};
use crate::properties::{animate_longhand, longhand_eq};

/// A CSS animation sampled for the element being styled.
#[derive(Clone)]
pub(super) struct Effect {
    /// Its `@keyframes` rule, in `StyleSet::keyframes`.
    keyframes: u32,
    /// The iteration progress.
    progress: f64,
    /// In the before phase (the easing's before flag).
    before: bool,
    /// The default keyframe easing.
    easing: Easing,
}

/// Which box of the element `pseudo` is, if animations run on it.
pub(super) fn animated_pseudo(pseudo: Pseudo) -> Option<PseudoElement> {
    match pseudo {
        Pseudo::None => Some(PseudoElement::None),
        Pseudo::Before => Some(PseudoElement::Before),
        Pseudo::After => Some(PseudoElement::After),
        _ => None,
    }
}

/// True for the properties that do not animate at all (their animation
/// type is "not animatable").
fn not_animatable(id: PropertyId) -> bool {
    use PropertyId as P;
    crate::motion::is_motion(id)
        || matches!(
            id,
            P::Direction
                | P::UnicodeBidi
                | P::WritingMode
                | P::TextOrientation
                | P::TextCombineUpright
                | P::ContainerType
        )
}

/// The value a fraction `p` of the way from `from` to `to` for a property
/// that does not interpolate: the start value for the first half, the
/// end value for the second. `display` shows a value other than `none`
/// all the way through (CSS Display 4, section 2.9).
fn discrete(
    id: PropertyId,
    from: &ComputedStyle,
    to: &ComputedStyle,
    p: f64,
    out: &mut ComputedStyle,
) {
    let take_end = if id == PropertyId::Display
        && (from.layout.display == Display::None) != (to.layout.display == Display::None)
    {
        if p <= 0.0 {
            false
        } else if p >= 1.0 {
            true
        } else {
            from.layout.display == Display::None
        }
    } else {
        p >= 0.5
    };
    copy_longhand(id, out, if take_end { to } else { from });
}

fn mix_of(from: &ComputedStyle, to: &ComputedStyle) -> Mix {
    Mix {
        from_color: from.text.color,
        to_color: to.text.color,
    }
}

/// Writes the value of `id` between `from` and `to` into `out`.
fn blend(
    id: PropertyId,
    from: &ComputedStyle,
    to: &ComputedStyle,
    p: f64,
    out: &mut ComputedStyle,
) {
    if p == 0.0 {
        copy_longhand(id, out, from);
    } else if p == 1.0 {
        copy_longhand(id, out, to);
    } else if !animate_longhand(id, from, to, p, &mix_of(from, to), out) {
        discrete(id, from, to, p, out);
    }
    clamp_animated(id, out);
}

/// True if a transition of `id` from `from` to `to` can run: the values
/// interpolate, or discrete steps are allowed.
fn transitionable(
    id: PropertyId,
    from: &ComputedStyle,
    to: &ComputedStyle,
    discrete: bool,
) -> bool {
    if discrete {
        return true;
    }
    let mut probe = from.clone();
    animate_longhand(id, from, to, 0.5, &mix_of(from, to), &mut probe)
}

/// Keeps an interpolated value in its property's range, which an easing
/// that overshoots can leave.
fn clamp_animated(id: PropertyId, style: &mut ComputedStyle) {
    use PropertyId as P;
    fn length(value: &mut LengthPercentage) {
        match value {
            LengthPercentage::Px(v) | LengthPercentage::Percent(v) if *v < 0.0 => *v = 0.0,
            _ => {}
        }
    }
    fn size(value: &mut Size) {
        match value {
            Size::Px(v) | Size::Percent(v) if *v < 0.0 => *v = 0.0,
            _ => {}
        }
    }
    macro_rules! at_least_zero {
        ($group:ident . $($field:ident).+) => {
            if style.$group.$($field).+ < 0.0 {
                Arc::make_mut(&mut style.$group).$($field).+ = 0.0;
            }
        };
    }
    match id {
        P::Opacity => {
            let value = style.paint.opacity.clamp(0.0, 1.0);
            if value != style.paint.opacity {
                Arc::make_mut(&mut style.paint).opacity = value;
            }
        }
        P::FontSize => at_least_zero!(font.size),
        P::TabSize => at_least_zero!(text.tab_size),
        P::Zoom => at_least_zero!(layout.zoom),
        P::FlexGrow => at_least_zero!(flex.grow),
        P::FlexShrink => at_least_zero!(flex.shrink),
        P::OutlineWidth => at_least_zero!(paint.outline_width),
        P::BorderTopWidth => at_least_zero!(border.top.width),
        P::BorderRightWidth => at_least_zero!(border.right.width),
        P::BorderBottomWidth => at_least_zero!(border.bottom.width),
        P::BorderLeftWidth => at_least_zero!(border.left.width),
        P::BorderSpacing => {
            let (x, y) = style.text.border_spacing;
            if x < 0.0 || y < 0.0 {
                Arc::make_mut(&mut style.text).border_spacing = (x.max(0.0), y.max(0.0));
            }
        }
        P::PaddingTop => length(&mut Arc::make_mut(&mut style.padding).top),
        P::PaddingRight => length(&mut Arc::make_mut(&mut style.padding).right),
        P::PaddingBottom => length(&mut Arc::make_mut(&mut style.padding).bottom),
        P::PaddingLeft => length(&mut Arc::make_mut(&mut style.padding).left),
        P::Width => size(&mut Arc::make_mut(&mut style.size).width),
        P::Height => size(&mut Arc::make_mut(&mut style.size).height),
        P::MinWidth => size(&mut Arc::make_mut(&mut style.size).min_width),
        P::MinHeight => size(&mut Arc::make_mut(&mut style.size).min_height),
        _ => {}
    }
}

/// The properties a `transition-property` list names, each with the
/// index of the entry that names it last, physical for the element's
/// writing mode and direction.
fn transition_targets(motion: &Motion, mode: WritingMode, rtl: bool) -> Vec<(PropertyId, usize)> {
    let mut slot = [usize::MAX; PropertyId::COUNT];
    let add = |id: PropertyId, index: usize, slot: &mut [usize; PropertyId::COUNT]| {
        let id = id.physical_in(mode, rtl).unwrap_or(id);
        if !not_animatable(id) {
            slot[id as usize] = index;
        }
    };
    for (index, item) in motion.transition_property.iter().enumerate() {
        match item {
            TransitionProperty::None => {}
            TransitionProperty::All => {
                for &id in PropertyId::ALL {
                    if !id.is_logical() {
                        add(id, index, &mut slot);
                    }
                }
            }
            TransitionProperty::Name(name) => match crate::properties::lookup(name) {
                Some(PropertyName::Longhand(id)) => add(id, index, &mut slot),
                Some(PropertyName::Shorthand(shorthand)) => {
                    for &id in shorthand.longhands() {
                        add(id, index, &mut slot);
                    }
                }
                None => {}
            },
        }
    }
    slot.iter()
        .enumerate()
        .filter(|(_, index)| **index != usize::MAX)
        .filter_map(|(id, index)| Some((PropertyId::from_index(id)?, *index)))
        .collect()
}

impl Engine<'_> {
    /// True if the element or pseudo-element with this style takes part
    /// in animations: it declares some, or has some running.
    pub(super) fn wants_animation(
        &self,
        node: NodeId,
        pseudo: Pseudo,
        style: &ComputedStyle,
    ) -> bool {
        let Some(animations) = &self.anim else {
            return false;
        };
        if animated_pseudo(pseudo).is_none() {
            return false;
        }
        !style.paint.motion.is_initial() || animations.has(pseudo_key(node, pseudo))
    }

    /// True if an ancestor of `node` (or `node` itself, for a
    /// pseudo-element) has `display: none`: then nothing animates.
    fn in_hidden_subtree(&self, node: NodeId, include_self: bool) -> bool {
        let mut next = if include_self {
            Some(node)
        } else {
            self.doc.parent(node)
        };
        let mut steps = 0;
        while let Some(current) = next {
            if self.doc.kind(current) != NodeKind::Element || steps > 100_000 {
                return false;
            }
            let hidden = self
                .style_id(current)
                .and_then(|id| self.interner.styles.get(id as usize))
                .is_some_and(|style| style.layout.display == Display::None);
            if hidden {
                return true;
            }
            next = self.doc.parent(current);
            steps += 1;
        }
        false
    }

    /// Brings the element's CSS animations in line with its
    /// `animation-*` values (CSS Animations 1, section 4): new names
    /// start now, names gone are cancelled, the others take the new
    /// timing and play state. Samples each one into `self.effects`.
    /// Returns true if there is anything to apply: effects, or
    /// transitions to look at.
    pub(super) fn prepare_animations(
        &mut self,
        node: NodeId,
        pseudo: Pseudo,
        style: &ComputedStyle,
    ) -> bool {
        self.effects.clear();
        self.animated_props.clear();
        let Some(kind) = animated_pseudo(pseudo) else {
            return false;
        };
        let key = pseudo_key(node, pseudo);
        let motion = style.paint.motion.clone();
        let declares = motion.has_animations() || motion.has_transitions();
        let Some(animations) = self.anim.as_ref() else {
            return false;
        };
        if !declares && !animations.has(key) {
            return false;
        }
        let hidden = style.layout.display == Display::None
            || self.in_hidden_subtree(node, pseudo != Pseudo::None);
        self.anim_hidden = hidden;
        let Some(mut animations) = self.anim.take() else {
            return false;
        };
        let now = animations.now();
        let mut events: Vec<(AnimationEventKind, Arc<str>, f64)> = Vec::new();
        let mut found = Vec::new();
        let state = animations.state(key, node, kind);
        let mut old = std::mem::take(&mut state.animations);
        let mut new = Vec::with_capacity(old.len());
        if !hidden {
            for (index, entry) in motion.animation_name.iter().enumerate() {
                let Some(name) = entry.name() else {
                    continue;
                };
                let Some(rule) = self.set.keyframes_named(name) else {
                    continue;
                };
                let timing = Timing {
                    duration: motion
                        .animation_duration
                        .cyclic(index)
                        .copied()
                        .unwrap_or(0.0),
                    delay: motion.animation_delay.cyclic(index).copied().unwrap_or(0.0),
                    iterations: motion
                        .animation_iteration_count
                        .cyclic(index)
                        .copied()
                        .unwrap_or(1.0),
                    direction: motion
                        .animation_direction
                        .cyclic(index)
                        .copied()
                        .unwrap_or(crate::motion::AnimationDirection::Normal),
                    fill: motion
                        .animation_fill_mode
                        .cyclic(index)
                        .copied()
                        .unwrap_or(crate::motion::FillMode::None),
                };
                let easing = motion
                    .animation_timing_function
                    .cyclic(index)
                    .cloned()
                    .unwrap_or(Easing::Ease);
                let paused = motion.animation_play_state.cyclic(index) == Some(&PlayState::Paused);
                let mut animation = match old.iter().position(|known| known.name == *name) {
                    Some(position) => {
                        let mut known = old.remove(position);
                        known.timing = timing;
                        known.easing = easing;
                        known
                    }
                    None => CssAnimation {
                        name: name.clone(),
                        start: now,
                        hold: None,
                        timing,
                        easing,
                        last: None,
                        rate: 1.0,
                        play_override: None,
                        cancelled: false,
                        id: 0,
                    },
                };
                if animation.cancelled {
                    // Cancelled by script: idle while the name stays.
                    new.push(animation);
                    continue;
                }
                let paused = animation.play_override.unwrap_or(paused);
                match (paused, animation.hold) {
                    (true, None) => {
                        let local = if animation.last.is_none() {
                            0.0
                        } else {
                            (now - animation.start) * animation.rate
                        };
                        animation.hold = Some(local);
                    }
                    (false, Some(held)) if animation.rate != 0.0 => {
                        animation.start = now - held / animation.rate;
                        animation.hold = None;
                    }
                    _ => {}
                }
                let sample = animation.timing.sample(animation.local_time(now));
                found.clear();
                animation_events(&animation.timing, animation.last, &sample, &mut found);
                for (kind, elapsed) in found.drain(..) {
                    events.push((kind, animation.name.clone(), elapsed));
                }
                animation.last = Some((sample.phase, sample.iteration));
                if let Some(progress) = sample.progress {
                    self.effects.push(Effect {
                        keyframes: rule,
                        progress,
                        before: sample.phase == Phase::Before,
                        easing: animation.easing.clone(),
                    });
                }
                new.push(animation);
            }
        }
        for gone in old {
            if !gone.cancelled && matches!(gone.last, Some((Phase::Before | Phase::Active, _))) {
                let sample = gone.timing.sample(gone.local_time(now));
                events.push((
                    AnimationEventKind::AnimationCancel,
                    gone.name.clone(),
                    sample.active_time.unwrap_or(0.0) / 1000.0,
                ));
            }
        }
        state.animations = new;
        // Script animations apply over the CSS ones (Web Animations 1
        // section 5.4.2), and fire no CSS events.
        if !hidden {
            for animation in state.scripted.iter_mut() {
                let Some(rule) = self.set.keyframes_named(&animation.name) else {
                    continue;
                };
                let sample = animation.timing.sample(animation.local_time(now));
                animation.last = Some((sample.phase, sample.iteration));
                if let Some(progress) = sample.progress {
                    self.effects.push(Effect {
                        keyframes: rule,
                        progress,
                        before: sample.phase == Phase::Before,
                        easing: animation.easing.clone(),
                    });
                }
            }
        }
        let more = !state.transitions.is_empty() || state.before.is_some() || !state.scripted.is_empty();
        for (kind_of_event, name, elapsed) in events {
            animations.push_event(node, kind, kind_of_event, &name, elapsed);
        }
        self.anim = Some(animations);
        self.animated = true;
        !self.effects.is_empty() || declares || more
    }

    /// True if the declaration that won `id` is `!important`, which beats
    /// animations (CSS Cascade 5, section 6.1).
    fn declared_important(&self, id: PropertyId, matched: &[Matched]) -> bool {
        let slot = id as usize;
        let Some(index) = self.slots.decl[slot].checked_sub(1) else {
            return false;
        };
        let from = self.slots.from[slot];
        matched
            .get(from as usize)
            .and_then(|entry| self.set.rules.get(entry.rule as usize))
            .is_some_and(|rule| index >= rule.decls.saturating_add(rule.normal))
    }

    /// The computed value of a keyframe's declaration of `id`, as a style
    /// that is `base` but for that property.
    fn keyframe_style(
        &mut self,
        id: PropertyId,
        spec: &Spec,
        base: &ComputedStyle,
        cx: &Context,
    ) -> ComputedStyle {
        let mut style = base.clone();
        let resolved: Resolved;
        let spec = match spec {
            Spec::Pending { value, shorthand } => {
                resolved = self.resolve_pending(*value, *shorthand, id, base.vars);
                match resolved
                    .as_ref()
                    .and_then(|list| list.iter().find(|entry| entry.0 == id))
                {
                    Some(entry) => &entry.1,
                    None => return style,
                }
            }
            other => other,
        };
        match spec {
            Spec::Wide(Wide::Initial) if id == PropertyId::FontSize => {
                apply::apply(id, &Spec::Kw(parse::FONT_SIZE_MEDIUM), &mut style, cx);
            }
            Spec::Wide(Wide::Initial) => copy_longhand(id, &mut style, &self.initial),
            Spec::Wide(Wide::Inherit) => copy_longhand(id, &mut style, cx.parent),
            Spec::Wide(Wide::Unset) => {
                let source = if id.inherited() {
                    cx.parent
                } else {
                    &self.initial
                };
                copy_longhand(id, &mut style, source);
            }
            Spec::Wide(_) | Spec::Pending { .. } => {}
            value => {
                let measured: Spec;
                let value = if self.metrics.is_active() && uses_font_metrics(value) {
                    let source = if id == PropertyId::FontSize {
                        cx.parent
                    } else {
                        base
                    };
                    let upright = source.text.writing_mode.is_vertical()
                        && source.text.text_orientation == crate::TextOrientation::Upright;
                    let (ex, ch) = self.metrics.units(&source.font, upright);
                    measured = with_font_metrics(value, ex, ch);
                    &measured
                } else {
                    value
                };
                apply::apply(id, value, &mut style, cx);
            }
        }
        style
    }

    /// Writes the values of the sampled CSS animations into `style`:
    /// `font-size` alone when `font_phase` is set, every other property
    /// otherwise. Later animations in `animation-name` win over earlier
    /// ones; `!important` declarations win over both.
    pub(super) fn apply_animations(
        &mut self,
        font_phase: bool,
        matched: &[Matched],
        style: &mut ComputedStyle,
        cx: &Context,
        how: &mut Adjust,
    ) {
        if self.effects.is_empty() {
            return;
        }
        let mode = style.text.writing_mode;
        let rtl = style.text.direction == Direction::Rtl;
        let effects = std::mem::take(&mut self.effects);
        for effect in &effects {
            // The properties of the rule, in order of first appearance.
            let mut properties: Vec<PropertyId> = Vec::new();
            let Some(rule) = self.set.keyframes.get(effect.keyframes as usize) else {
                continue;
            };
            for frame in &rule.frames {
                for decl in &frame.decls {
                    let id = decl.id.physical_in(mode, rtl).unwrap_or(decl.id);
                    if !properties.contains(&id) {
                        properties.push(id);
                    }
                }
            }
            for id in properties {
                if font_phase != (id == PropertyId::FontSize)
                    || not_animatable(id)
                    || self.declared_important(id, matched)
                {
                    continue;
                }
                // The property's keyframes: (offset, easing, value), one per
                // offset (the last declaration at an offset wins).
                let mut frames: Vec<(f32, Option<Easing>, Option<Spec>)> = Vec::new();
                let Some(rule) = self.set.keyframes.get(effect.keyframes as usize) else {
                    break;
                };
                for frame in &rule.frames {
                    let Some(decl) = frame
                        .decls
                        .iter()
                        .rev()
                        .find(|decl| decl.id.physical_in(mode, rtl).unwrap_or(decl.id) == id)
                    else {
                        continue;
                    };
                    match frames.last_mut() {
                        Some(last) if last.0 == frame.offset => {
                            *last = (frame.offset, frame.easing.clone(), Some(decl.value.clone()));
                        }
                        _ => frames.push((
                            frame.offset,
                            frame.easing.clone(),
                            Some(decl.value.clone()),
                        )),
                    }
                }
                if frames.is_empty() {
                    continue;
                }
                // Missing ends take the underlying value (a neutral
                // keyframe; Web Animations 1, section 5.3.4).
                if frames[0].0 > 0.0 {
                    frames.insert(0, (0.0, None, None));
                }
                if frames.last().is_some_and(|last| last.0 < 1.0) {
                    frames.push((1.0, None, None));
                }
                if frames.len() < 2 {
                    // A single keyframe at both ends: it holds throughout.
                    let only = frames[0].2.clone();
                    let base = style.clone();
                    let value = match &only {
                        Some(spec) => self.keyframe_style(id, spec, &base, cx),
                        None => base,
                    };
                    copy_longhand(id, style, &value);
                    mark_set(how, id);
                    self.animated_props.push(id);
                    continue;
                }
                let f = effect.progress;
                let last = frames.len() - 1;
                let mut start = 0;
                if f >= 1.0 {
                    start = last - 1;
                } else {
                    for (index, frame) in frames.iter().enumerate().take(last) {
                        if f64::from(frame.0) <= f {
                            start = index;
                        }
                    }
                }
                let (from_offset, from_easing, from_spec) = frames[start].clone();
                let (to_offset, _, to_spec) = frames[start + 1].clone();
                let span = f64::from(to_offset) - f64::from(from_offset);
                let local = if span > 0.0 {
                    (f - f64::from(from_offset)) / span
                } else {
                    1.0
                };
                let easing = from_easing.as_ref().unwrap_or(&effect.easing);
                let eased = easing.apply(local, effect.before);
                let base = style.clone();
                let from = match &from_spec {
                    Some(spec) => self.keyframe_style(id, spec, &base, cx),
                    None => base.clone(),
                };
                let to = match &to_spec {
                    Some(spec) => self.keyframe_style(id, spec, &base, cx),
                    None => base,
                };
                blend(id, &from, &to, eased, style);
                mark_set(how, id);
                self.animated_props.push(id);
            }
        }
        self.effects = effects;
    }

    /// CSS Transitions 1, section 3: compares the after-change style
    /// `style` with the one of the last styling, starts, reverses and
    /// cancels transitions, and writes the running ones' values into
    /// `style`.
    pub(super) fn run_transitions(
        &mut self,
        node: NodeId,
        pseudo: Pseudo,
        style: &mut ComputedStyle,
    ) {
        let Some(kind) = animated_pseudo(pseudo) else {
            return;
        };
        let Some(mut animations) = self.anim.take() else {
            return;
        };
        let now = animations.now();
        let key = pseudo_key(node, pseudo);
        let hidden = self.anim_hidden;
        let motion = style.paint.motion.clone();
        let mode = style.text.writing_mode;
        let rtl = style.text.direction == Direction::Rtl;
        let targets = if hidden || !motion.has_transitions() {
            Vec::new()
        } else {
            transition_targets(&motion, mode, rtl)
        };
        let mut events: Vec<(AnimationEventKind, Arc<str>, f64)> = Vec::new();
        let state = animations.state(key, node, kind);
        let cancel = |transition: &CssTransition,
                      events: &mut Vec<(AnimationEventKind, Arc<str>, f64)>| {
            if transition.last != Some(Phase::After) {
                let elapsed = (transition.local_time(now) - transition.delay)
                    .clamp(0.0, transition.duration.max(0.0));
                events.push((
                    AnimationEventKind::TransitionCancel,
                    transition.name.clone(),
                    elapsed / 1000.0,
                ));
            }
        };
        // Transitions of properties no longer listed, or listed with no
        // duration, are cancelled.
        let mut index = 0;
        while index < state.transitions.len() {
            let property = state.transitions[index].property;
            let keep = targets
                .iter()
                .find(|(id, _)| *id == property)
                .is_some_and(|(_, entry)| {
                    let duration = motion
                        .transition_duration
                        .cyclic(*entry)
                        .copied()
                        .unwrap_or(0.0);
                    let delay = motion
                        .transition_delay
                        .cyclic(*entry)
                        .copied()
                        .unwrap_or(0.0);
                    duration.max(0.0) + delay > 0.0
                });
            if keep {
                index += 1;
            } else {
                let gone = state.transitions.remove(index);
                cancel(&gone, &mut events);
            }
        }
        let before = state.before.take();
        if let Some(before) = before.as_ref()
            && !hidden
        {
            for &(id, entry) in &targets {
                if self.animated_props.contains(&id) {
                    continue;
                }
                let duration = motion
                    .transition_duration
                    .cyclic(entry)
                    .copied()
                    .unwrap_or(0.0);
                let delay = motion
                    .transition_delay
                    .cyclic(entry)
                    .copied()
                    .unwrap_or(0.0);
                let easing = motion
                    .transition_timing_function
                    .cyclic(entry)
                    .cloned()
                    .unwrap_or(Easing::Ease);
                let allow_discrete = motion.transition_behavior.cyclic(entry)
                    == Some(&TransitionBehavior::AllowDiscrete);
                let combined = duration.max(0.0) + delay;
                let name: Arc<str> = Arc::from(id.name());
                let running = state.transitions.iter().position(|t| t.property == id);
                let started = match running {
                    None => {
                        if combined <= 0.0
                            || longhand_eq(id, before, style)
                            || !transitionable(id, before, style, allow_discrete)
                        {
                            continue;
                        }
                        CssTransition {
                            property: id,
                            name,
                            from: before.clone(),
                            to: style.clone(),
                            reversing_start: before.clone(),
                            shortening: 1.0,
                            start: now,
                            duration,
                            delay,
                            easing,
                            last: None,
                            hold: None,
                        }
                    }
                    Some(position) => {
                        if longhand_eq(id, &state.transitions[position].to, style) {
                            continue;
                        }
                        let old = state.transitions.remove(position);
                        let (_, eased) = old.progress(now);
                        let mut current = style.clone();
                        blend(id, &old.from, &old.to, eased, &mut current);
                        cancel(&old, &mut events);
                        if combined <= 0.0
                            || longhand_eq(id, &current, style)
                            || !transitionable(id, &current, style, allow_discrete)
                        {
                            continue;
                        }
                        if longhand_eq(id, &old.reversing_start, style) {
                            // Going back: shorter, as far as it had come.
                            let factor = (eased * old.shortening + 1.0 - old.shortening)
                                .abs()
                                .clamp(0.0, 1.0);
                            CssTransition {
                                property: id,
                                name,
                                from: current,
                                to: style.clone(),
                                reversing_start: old.to.clone(),
                                shortening: factor,
                                start: now,
                                duration: duration * factor,
                                delay: if delay < 0.0 { delay * factor } else { delay },
                                easing,
                                last: None,
                                hold: None,
                            }
                        } else {
                            CssTransition {
                                property: id,
                                name,
                                reversing_start: current.clone(),
                                from: current,
                                to: style.clone(),
                                shortening: 1.0,
                                start: now,
                                duration,
                                delay,
                                easing,
                                last: None,
                                hold: None,
                            }
                        }
                    }
                };
                state.transitions.push(started);
            }
        }
        if hidden {
            for gone in state.transitions.drain(..) {
                cancel(&gone, &mut events);
            }
        }
        // The after-change style is the next styling's before-change style.
        state.before = (!hidden && (motion.has_transitions() || !state.transitions.is_empty()))
            .then(|| style.clone());
        let mut found = Vec::new();
        state.transitions.retain_mut(|transition| {
            let (phase, eased) = transition.progress(now);
            found.clear();
            transition_events(&transition.timing(), transition.last, phase, &mut found);
            for (kind, elapsed) in found.drain(..) {
                events.push((kind, transition.name.clone(), elapsed));
            }
            transition.last = Some(phase);
            if phase == Phase::After {
                return false;
            }
            blend(
                transition.property,
                &transition.from,
                &transition.to,
                eased,
                style,
            );
            true
        });
        for (kind_of_event, name, elapsed) in events {
            animations.push_event(node, kind, kind_of_event, &name, elapsed);
        }
        self.anim = Some(animations);
    }
}

/// Takes the host's timeline for a styling pass.
pub(super) fn begin(animations: &mut Animations) -> Animations {
    let mut taken = std::mem::take(animations);
    taken.begin_pass();
    taken
}

/// Gives it back.
pub(super) fn end(mut taken: Animations, animations: &mut Animations) {
    taken.end_pass();
    *animations = taken;
}
