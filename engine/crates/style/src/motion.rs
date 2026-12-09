//! The `transition-*` and `animation-*` properties (CSS Transitions 1,
//! CSS Animations 1): their computed values, parsing and serialization.
//!
//! Every one of them is a list. They live together in [`Motion`], behind
//! an [`Extra`](crate::Extra) in the paint group, so an element that sets
//! none of them pays one empty pointer.

use std::sync::{Arc, OnceLock};

use feather_css::{BlockKind, ComponentValue, CssArena, Token};

use crate::computed::ExtraValues;
use crate::easing::{self, Easing, push_number};
use crate::parse::{Cur, number};
use crate::properties::{PropertyId, Spec};
use crate::values::{HashBits, hash_struct};

/// An immutable list, shared between the styles that hold it.
#[derive(Clone, PartialEq, Debug)]
pub struct List<T>(Arc<[T]>);

impl<T> List<T> {
    pub fn new(items: Vec<T>) -> List<T> {
        List(Arc::from(items))
    }

    pub fn as_slice(&self) -> &[T] {
        &self.0
    }

    /// The item for entry `index` of a coordinating list: the lists
    /// repeat (CSS Animations 1, section 4.3; CSS Transitions 1, 2).
    pub fn cyclic(&self, index: usize) -> Option<&T> {
        let len = self.0.len();
        if len == 0 {
            None
        } else {
            self.0.get(index % len)
        }
    }
}

impl<T> std::ops::Deref for List<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.0
    }
}

impl<T: HashBits> HashBits for List<T> {
    fn hash_bits<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.hash_bits(state);
    }
}

impl HashBits for f64 {
    fn hash_bits<H: std::hash::Hasher>(&self, state: &mut H) {
        state.write_u64(self.to_bits());
    }
}

/// One entry of `transition-property`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum TransitionProperty {
    /// `none`; only ever alone in the list.
    None,
    All,
    /// A property name: lowercase if it is one the engine knows, as
    /// written otherwise (custom properties keep their case).
    Name(Arc<str>),
}

/// One entry of `animation-name`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum AnimationName {
    None,
    /// A `<custom-ident>`.
    Ident(Arc<str>),
    /// A `<string>`.
    String(Arc<str>),
}

impl AnimationName {
    /// The name `@keyframes` rules are matched by.
    pub fn name(&self) -> Option<&Arc<str>> {
        match self {
            AnimationName::None => None,
            AnimationName::Ident(name) | AnimationName::String(name) => Some(name),
        }
    }
}

macro_rules! motion_keyword {
    ($(#[$meta:meta])* $name:ident { $($variant:ident = $css:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        pub enum $name {
            $($variant),+
        }

        impl $name {
            pub fn as_css(self) -> &'static str {
                match self {
                    $($name::$variant => $css),+
                }
            }

            pub(crate) fn from_css(keyword: &str) -> Option<$name> {
                $(
                    if keyword.eq_ignore_ascii_case($css) {
                        return Some($name::$variant);
                    }
                )+
                None
            }
        }

        impl HashBits for $name {
            fn hash_bits<H: std::hash::Hasher>(&self, state: &mut H) {
                std::hash::Hash::hash(self, state);
            }
        }
    };
}

motion_keyword!(
    /// `animation-direction`.
    AnimationDirection {
        Normal = "normal",
        Reverse = "reverse",
        Alternate = "alternate",
        AlternateReverse = "alternate-reverse",
    }
);

motion_keyword!(
    /// `animation-fill-mode`.
    FillMode {
        None = "none",
        Forwards = "forwards",
        Backwards = "backwards",
        Both = "both",
    }
);

motion_keyword!(
    /// `animation-play-state`.
    PlayState {
        Running = "running",
        Paused = "paused",
    }
);

motion_keyword!(
    /// `transition-behavior`.
    TransitionBehavior {
        Normal = "normal",
        AllowDiscrete = "allow-discrete",
    }
);

impl HashBits for TransitionProperty {
    fn hash_bits<H: std::hash::Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(self, state);
    }
}

impl HashBits for AnimationName {
    fn hash_bits<H: std::hash::Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(self, state);
    }
}

impl FillMode {
    pub fn backwards(self) -> bool {
        matches!(self, FillMode::Backwards | FillMode::Both)
    }

    pub fn forwards(self) -> bool {
        matches!(self, FillMode::Forwards | FillMode::Both)
    }
}

/// The computed `transition-*` and `animation-*` properties. Times are
/// milliseconds; an iteration count of `infinite` is `f64::INFINITY`.
#[derive(Clone, PartialEq, Debug)]
pub struct Motion {
    pub transition_property: List<TransitionProperty>,
    pub transition_duration: List<f64>,
    pub transition_timing_function: List<Easing>,
    pub transition_delay: List<f64>,
    pub transition_behavior: List<TransitionBehavior>,
    pub animation_name: List<AnimationName>,
    pub animation_duration: List<f64>,
    pub animation_timing_function: List<Easing>,
    pub animation_delay: List<f64>,
    pub animation_iteration_count: List<f64>,
    pub animation_direction: List<AnimationDirection>,
    pub animation_fill_mode: List<FillMode>,
    pub animation_play_state: List<PlayState>,
}

hash_struct!(Motion {
    transition_property,
    transition_duration,
    transition_timing_function,
    transition_delay,
    transition_behavior,
    animation_name,
    animation_duration,
    animation_timing_function,
    animation_delay,
    animation_iteration_count,
    animation_direction,
    animation_fill_mode,
    animation_play_state,
});

impl ExtraValues for Motion {
    fn initial() -> &'static Motion {
        static INITIAL: OnceLock<Motion> = OnceLock::new();
        INITIAL.get_or_init(|| Motion {
            transition_property: List::new(vec![TransitionProperty::All]),
            transition_duration: List::new(vec![0.0]),
            transition_timing_function: List::new(vec![Easing::Ease]),
            transition_delay: List::new(vec![0.0]),
            transition_behavior: List::new(vec![TransitionBehavior::Normal]),
            animation_name: List::new(vec![AnimationName::None]),
            animation_duration: List::new(vec![0.0]),
            animation_timing_function: List::new(vec![Easing::Ease]),
            animation_delay: List::new(vec![0.0]),
            animation_iteration_count: List::new(vec![1.0]),
            animation_direction: List::new(vec![AnimationDirection::Normal]),
            animation_fill_mode: List::new(vec![FillMode::None]),
            animation_play_state: List::new(vec![PlayState::Running]),
        })
    }
}

impl Motion {
    /// True if some entry of `animation-name` names keyframes.
    pub fn has_animations(&self) -> bool {
        self.animation_name.iter().any(|name| name.name().is_some())
    }

    /// True if some transition could run: a property is named and its
    /// combined duration (duration plus delay) is above zero.
    pub fn has_transitions(&self) -> bool {
        if matches!(
            self.transition_property.as_slice(),
            [TransitionProperty::None]
        ) {
            return false;
        }
        (0..self.transition_property.len()).any(|index| {
            let duration = self
                .transition_duration
                .cyclic(index)
                .copied()
                .unwrap_or(0.0);
            let delay = self.transition_delay.cyclic(index).copied().unwrap_or(0.0);
            duration.max(0.0) + delay > 0.0
        })
    }
}

/// A parsed value of one of the motion longhands, already in computed
/// form (times do not depend on anything).
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum MotionSpec {
    Properties(List<TransitionProperty>),
    Times(List<f64>),
    Easings(List<Easing>),
    Behaviors(List<TransitionBehavior>),
    Names(List<AnimationName>),
    Counts(List<f64>),
    Directions(List<AnimationDirection>),
    Fills(List<FillMode>),
    PlayStates(List<PlayState>),
}

/// True for the motion longhands.
pub(crate) fn is_motion(id: PropertyId) -> bool {
    use PropertyId as P;
    matches!(
        id,
        P::TransitionProperty
            | P::TransitionDuration
            | P::TransitionTimingFunction
            | P::TransitionDelay
            | P::TransitionBehavior
            | P::AnimationName
            | P::AnimationDuration
            | P::AnimationTimingFunction
            | P::AnimationDelay
            | P::AnimationIterationCount
            | P::AnimationDirection
            | P::AnimationFillMode
            | P::AnimationPlayState
    )
}

/// Stores a motion value. Returns false if the value does not fit the
/// property.
pub(crate) fn apply(id: PropertyId, spec: &MotionSpec, motion: &mut Motion) -> bool {
    use PropertyId as P;
    match (id, spec) {
        (P::TransitionProperty, MotionSpec::Properties(list)) => {
            motion.transition_property = list.clone()
        }
        (P::TransitionDuration, MotionSpec::Times(list)) => {
            motion.transition_duration = list.clone()
        }
        (P::TransitionTimingFunction, MotionSpec::Easings(list)) => {
            motion.transition_timing_function = list.clone()
        }
        (P::TransitionDelay, MotionSpec::Times(list)) => motion.transition_delay = list.clone(),
        (P::TransitionBehavior, MotionSpec::Behaviors(list)) => {
            motion.transition_behavior = list.clone()
        }
        (P::AnimationName, MotionSpec::Names(list)) => motion.animation_name = list.clone(),
        (P::AnimationDuration, MotionSpec::Times(list)) => motion.animation_duration = list.clone(),
        (P::AnimationTimingFunction, MotionSpec::Easings(list)) => {
            motion.animation_timing_function = list.clone()
        }
        (P::AnimationDelay, MotionSpec::Times(list)) => motion.animation_delay = list.clone(),
        (P::AnimationIterationCount, MotionSpec::Counts(list)) => {
            motion.animation_iteration_count = list.clone()
        }
        (P::AnimationDirection, MotionSpec::Directions(list)) => {
            motion.animation_direction = list.clone()
        }
        (P::AnimationFillMode, MotionSpec::Fills(list)) => {
            motion.animation_fill_mode = list.clone()
        }
        (P::AnimationPlayState, MotionSpec::PlayStates(list)) => {
            motion.animation_play_state = list.clone()
        }
        _ => return false,
    }
    true
}

// ----- parsing -----

/// At most this many entries in one list.
const MAX_ENTRIES: usize = 1024;

/// Parses a comma-separated list of `item`s.
fn list<T>(c: &mut Cur, mut item: impl FnMut(&mut Cur) -> Option<T>) -> Option<List<T>> {
    let mut items = Vec::new();
    loop {
        items.push(item(c)?);
        if items.len() > MAX_ENTRIES {
            return None;
        }
        if !c.comma() {
            break;
        }
    }
    Some(List::new(items))
}

/// `<time>` in milliseconds, also as a math function of times.
pub(crate) fn time(c: &mut Cur) -> Option<f64> {
    let value = match c.peek()? {
        ComponentValue::Token(Token::Dimension { num, unit }) => {
            let number = c.arena.number(*num).value;
            time_unit(c.arena.str(*unit))? * number
        }
        ComponentValue::Function { name, args } => {
            let name = c.arena.str(*name);
            if !matches!(
                name.to_ascii_lowercase().as_str(),
                "calc" | "min" | "max" | "clamp"
            ) {
                return None;
            }
            let value = math(name, c.arena.values(*args), c.arena, 0)?;
            match value {
                Quantity::Time(ms) => ms,
                Quantity::Number(_) => return None,
            }
        }
        _ => return None,
    };
    c.next();
    Some(if value.is_nan() { 0.0 } else { value })
}

fn time_unit(unit: &str) -> Option<f64> {
    if unit.eq_ignore_ascii_case("s") {
        Some(1000.0)
    } else if unit.eq_ignore_ascii_case("ms") {
        Some(1.0)
    } else {
        None
    }
}

/// A number or a time, in a math expression.
#[derive(Clone, Copy)]
enum Quantity {
    Number(f64),
    Time(f64),
}

const MAX_MATH_DEPTH: usize = 16;

/// `calc()`, `min()`, `max()` and `clamp()` over times and numbers, with
/// `infinity`, `-infinity`, `NaN`, `e` and `pi` (CSS Values 4, section
/// 10). Enough for the times of animations; lengths have their own.
fn math(name: &str, args: &[ComponentValue], arena: &CssArena, depth: usize) -> Option<Quantity> {
    if depth > MAX_MATH_DEPTH {
        return None;
    }
    let parts: Vec<&[ComponentValue]> = args
        .split(|value| *value == ComponentValue::Token(Token::Comma))
        .collect();
    let lower = name.to_ascii_lowercase();
    let values: Option<Vec<Quantity>> = parts
        .iter()
        .map(|part| sum(part, arena, depth + 1))
        .collect();
    let values = values?;
    let same_kind = |values: &[Quantity]| {
        values.windows(2).all(|pair| {
            matches!(
                (pair[0], pair[1]),
                (Quantity::Number(_), Quantity::Number(_)) | (Quantity::Time(_), Quantity::Time(_))
            )
        })
    };
    let raw = |q: Quantity| match q {
        Quantity::Number(v) | Quantity::Time(v) => v,
    };
    let wrap = |template: Quantity, value: f64| match template {
        Quantity::Number(_) => Quantity::Number(value),
        Quantity::Time(_) => Quantity::Time(value),
    };
    match lower.as_str() {
        "calc" | "-webkit-calc" => match values.as_slice() {
            [one] => Some(*one),
            _ => None,
        },
        "min" | "max" if !values.is_empty() && same_kind(&values) => {
            let first = values[0];
            let pick = values.iter().map(|q| raw(*q));
            let value = if lower == "min" {
                pick.fold(f64::INFINITY, f64::min)
            } else {
                pick.fold(f64::NEG_INFINITY, f64::max)
            };
            Some(wrap(first, value))
        }
        "clamp" if values.len() == 3 && same_kind(&values) => {
            let (low, value, high) = (raw(values[0]), raw(values[1]), raw(values[2]));
            Some(wrap(values[0], low.max(value.min(high))))
        }
        _ => None,
    }
}

fn significant(values: &[ComponentValue]) -> Vec<&ComponentValue> {
    values
        .iter()
        .filter(|value| **value != ComponentValue::Token(Token::Whitespace))
        .collect()
}

/// `<calc-sum>`: products joined by `+` and `-`.
fn sum(values: &[ComponentValue], arena: &CssArena, depth: usize) -> Option<Quantity> {
    let items = significant(values);
    let mut position = 0;
    let mut total = product(&items, &mut position, arena, depth)?;
    while position < items.len() {
        let sign = match items[position] {
            ComponentValue::Token(Token::Delim('+')) => 1.0,
            ComponentValue::Token(Token::Delim('-')) => -1.0,
            _ => return None,
        };
        position += 1;
        let next = product(&items, &mut position, arena, depth)?;
        total = match (total, next) {
            (Quantity::Number(a), Quantity::Number(b)) => Quantity::Number(a + sign * b),
            (Quantity::Time(a), Quantity::Time(b)) => Quantity::Time(a + sign * b),
            _ => return None,
        };
    }
    Some(total)
}

fn product(
    items: &[&ComponentValue],
    position: &mut usize,
    arena: &CssArena,
    depth: usize,
) -> Option<Quantity> {
    let mut value = factor(items.get(*position)?, arena, depth)?;
    *position += 1;
    while let Some(ComponentValue::Token(Token::Delim(op @ ('*' | '/')))) = items.get(*position) {
        *position += 1;
        let next = factor(items.get(*position)?, arena, depth)?;
        *position += 1;
        value = match (op, value, next) {
            ('*', Quantity::Number(a), Quantity::Number(b)) => Quantity::Number(a * b),
            ('*', Quantity::Time(a), Quantity::Number(b))
            | ('*', Quantity::Number(b), Quantity::Time(a)) => Quantity::Time(a * b),
            ('/', Quantity::Number(a), Quantity::Number(b)) => Quantity::Number(a / b),
            ('/', Quantity::Time(a), Quantity::Number(b)) => Quantity::Time(a / b),
            _ => return None,
        };
    }
    Some(value)
}

fn factor(value: &ComponentValue, arena: &CssArena, depth: usize) -> Option<Quantity> {
    match value {
        ComponentValue::Token(Token::Number(num)) => {
            Some(Quantity::Number(arena.number(*num).value))
        }
        ComponentValue::Token(Token::Dimension { num, unit }) => Some(Quantity::Time(
            time_unit(arena.str(*unit))? * arena.number(*num).value,
        )),
        ComponentValue::Token(Token::Ident(name)) => {
            let name = arena.str(*name).to_ascii_lowercase();
            Some(Quantity::Number(match name.as_str() {
                "infinity" => f64::INFINITY,
                "-infinity" => f64::NEG_INFINITY,
                "nan" => f64::NAN,
                "e" => std::f64::consts::E,
                "pi" => std::f64::consts::PI,
                _ => return None,
            }))
        }
        ComponentValue::SimpleBlock {
            kind: BlockKind::Paren,
            body,
        } => sum(arena.values(*body), arena, depth + 1),
        ComponentValue::Function { name, args } => {
            math(arena.str(*name), arena.values(*args), arena, depth + 1)
        }
        _ => None,
    }
}

fn non_negative_time(c: &mut Cur) -> Option<f64> {
    let saved = *c;
    let value = time(c)?;
    if value < 0.0 {
        *c = saved;
        return None;
    }
    Some(value)
}

fn iteration_count(c: &mut Cur) -> Option<f64> {
    if c.keyword("infinite") {
        return Some(f64::INFINITY);
    }
    let saved = *c;
    let value = f64::from(number(c)?);
    if value < 0.0 {
        *c = saved;
        return None;
    }
    Some(value)
}

/// The CSS-wide keywords and `default` are not `<custom-ident>`s.
fn reserved_ident(name: &str) -> bool {
    [
        "initial",
        "inherit",
        "unset",
        "revert",
        "revert-layer",
        "default",
    ]
    .iter()
    .any(|word| word.eq_ignore_ascii_case(name))
}

fn transition_property_item(c: &mut Cur) -> Option<TransitionProperty> {
    let name = c.ident()?;
    if name.eq_ignore_ascii_case("all") {
        return Some(TransitionProperty::All);
    }
    if name.eq_ignore_ascii_case("none") || reserved_ident(name) {
        return None;
    }
    Some(TransitionProperty::Name(property_name(name)))
}

/// A property name for `transition-property`: lowercase when the engine
/// knows the property, as written otherwise.
fn property_name(name: &str) -> Arc<str> {
    if name.starts_with("--") {
        return name.into();
    }
    let lower = name.to_ascii_lowercase();
    if crate::properties::lookup(&lower).is_some() {
        lower.into()
    } else {
        name.into()
    }
}

fn animation_name_item(c: &mut Cur) -> Option<AnimationName> {
    if let Some(text) = c.string() {
        // An empty name is no name (CSS Animations 1, section 3).
        return (!text.is_empty()).then(|| AnimationName::String(text.into()));
    }
    let name = c.ident()?;
    if name.eq_ignore_ascii_case("none") {
        return Some(AnimationName::None);
    }
    if reserved_ident(name) {
        return None;
    }
    Some(AnimationName::Ident(name.into()))
}

fn keyword_item<T>(c: &mut Cur, from: impl Fn(&str) -> Option<T>) -> Option<T> {
    let saved = *c;
    let value = from(c.ident()?);
    if value.is_none() {
        *c = saved;
    }
    value
}

/// Parses the value of a motion longhand.
pub(crate) fn longhand(id: PropertyId, c: &mut Cur) -> Option<Spec> {
    use PropertyId as P;
    let spec = match id {
        P::TransitionProperty => {
            if c.keyword("none") {
                MotionSpec::Properties(List::new(vec![TransitionProperty::None]))
            } else {
                MotionSpec::Properties(list(c, transition_property_item)?)
            }
        }
        P::TransitionDuration | P::AnimationDuration => MotionSpec::Times(list(c, |c| {
            if id == P::AnimationDuration && c.keyword("auto") {
                return Some(0.0);
            }
            non_negative_time(c)
        })?),
        P::TransitionDelay | P::AnimationDelay => MotionSpec::Times(list(c, time)?),
        P::TransitionTimingFunction | P::AnimationTimingFunction => {
            MotionSpec::Easings(list(c, easing::parse)?)
        }
        P::TransitionBehavior => {
            MotionSpec::Behaviors(list(c, |c| keyword_item(c, TransitionBehavior::from_css))?)
        }
        P::AnimationName => MotionSpec::Names(list(c, animation_name_item)?),
        P::AnimationIterationCount => MotionSpec::Counts(list(c, iteration_count)?),
        P::AnimationDirection => {
            MotionSpec::Directions(list(c, |c| keyword_item(c, AnimationDirection::from_css))?)
        }
        P::AnimationFillMode => {
            MotionSpec::Fills(list(c, |c| keyword_item(c, FillMode::from_css))?)
        }
        P::AnimationPlayState => {
            MotionSpec::PlayStates(list(c, |c| keyword_item(c, PlayState::from_css))?)
        }
        _ => return None,
    };
    Some(Spec::Motion(spec))
}

/// One `<single-transition>`.
struct SingleTransition {
    property: Option<TransitionProperty>,
    duration: Option<f64>,
    easing: Option<Easing>,
    delay: Option<f64>,
    behavior: Option<TransitionBehavior>,
}

fn single_transition(c: &mut Cur) -> Option<SingleTransition> {
    let mut single = SingleTransition {
        property: None,
        duration: None,
        easing: None,
        delay: None,
        behavior: None,
    };
    let mut any = false;
    loop {
        if matches!(c.peek(), None | Some(ComponentValue::Token(Token::Comma))) {
            break;
        }
        if let Some(value) = time(c) {
            if single.duration.is_none() {
                if value < 0.0 {
                    return None;
                }
                single.duration = Some(value);
            } else if single.delay.is_none() {
                single.delay = Some(value);
            } else {
                return None;
            }
        } else if single.easing.is_none()
            && let Some(value) = easing::parse(c)
        {
            single.easing = Some(value);
        } else if single.behavior.is_none()
            && let Some(value) = keyword_item(c, TransitionBehavior::from_css)
        {
            single.behavior = Some(value);
        } else if single.property.is_none() {
            if c.keyword("none") {
                single.property = Some(TransitionProperty::None);
            } else {
                single.property = Some(transition_property_item(c)?);
            }
        } else {
            return None;
        }
        any = true;
    }
    any.then_some(single)
}

/// One `<single-animation>`.
struct SingleAnimation {
    duration: Option<f64>,
    easing: Option<Easing>,
    delay: Option<f64>,
    count: Option<f64>,
    direction: Option<AnimationDirection>,
    fill: Option<FillMode>,
    play: Option<PlayState>,
    name: Option<AnimationName>,
}

fn single_animation(c: &mut Cur) -> Option<SingleAnimation> {
    let mut single = SingleAnimation {
        duration: None,
        easing: None,
        delay: None,
        count: None,
        direction: None,
        fill: None,
        play: None,
        name: None,
    };
    let mut any = false;
    loop {
        if matches!(c.peek(), None | Some(ComponentValue::Token(Token::Comma))) {
            break;
        }
        // Keywords of the other longhands come before the name (CSS
        // Animations 1, section 4.10).
        if let Some(value) = time(c) {
            if single.duration.is_none() {
                if value < 0.0 {
                    return None;
                }
                single.duration = Some(value);
            } else if single.delay.is_none() {
                single.delay = Some(value);
            } else {
                return None;
            }
        } else if single.easing.is_none()
            && let Some(value) = easing::parse(c)
        {
            single.easing = Some(value);
        } else if single.count.is_none()
            && let Some(value) = iteration_count(c)
        {
            single.count = Some(value);
        } else if single.direction.is_none()
            && let Some(value) = keyword_item(c, AnimationDirection::from_css)
        {
            single.direction = Some(value);
        } else if single.fill.is_none()
            && let Some(value) = keyword_item(c, FillMode::from_css)
        {
            single.fill = Some(value);
        } else if single.play.is_none()
            && let Some(value) = keyword_item(c, PlayState::from_css)
        {
            single.play = Some(value);
        } else if single.name.is_none() {
            single.name = Some(animation_name_item(c)?);
        } else {
            return None;
        }
        any = true;
    }
    any.then_some(single)
}

/// Parses the `transition` shorthand into its five longhands.
pub(crate) fn transition_shorthand(c: &mut Cur, out: &mut Vec<(PropertyId, Spec)>) -> bool {
    use PropertyId as P;
    let Some(items) = list(c, single_transition) else {
        return false;
    };
    // `none` only on its own.
    if items.len() > 1
        && items
            .iter()
            .any(|item| item.property == Some(TransitionProperty::None))
    {
        return false;
    }
    let initial = Motion::initial();
    let property = items
        .iter()
        .map(|item| item.property.clone().unwrap_or(TransitionProperty::All))
        .collect();
    let duration = items
        .iter()
        .map(|item| item.duration.unwrap_or(0.0))
        .collect();
    let easing = items
        .iter()
        .map(|item| {
            item.easing
                .clone()
                .unwrap_or_else(|| initial.transition_timing_function[0].clone())
        })
        .collect();
    let delay = items.iter().map(|item| item.delay.unwrap_or(0.0)).collect();
    let behavior = items
        .iter()
        .map(|item| item.behavior.unwrap_or(TransitionBehavior::Normal))
        .collect();
    out.push((
        P::TransitionProperty,
        Spec::Motion(MotionSpec::Properties(List::new(property))),
    ));
    out.push((
        P::TransitionDuration,
        Spec::Motion(MotionSpec::Times(List::new(duration))),
    ));
    out.push((
        P::TransitionTimingFunction,
        Spec::Motion(MotionSpec::Easings(List::new(easing))),
    ));
    out.push((
        P::TransitionDelay,
        Spec::Motion(MotionSpec::Times(List::new(delay))),
    ));
    out.push((
        P::TransitionBehavior,
        Spec::Motion(MotionSpec::Behaviors(List::new(behavior))),
    ));
    true
}

/// Parses the `animation` shorthand into its eight longhands.
pub(crate) fn animation_shorthand(c: &mut Cur, out: &mut Vec<(PropertyId, Spec)>) -> bool {
    use PropertyId as P;
    let Some(items) = list(c, single_animation) else {
        return false;
    };
    let names = items
        .iter()
        .map(|item| item.name.clone().unwrap_or(AnimationName::None))
        .collect();
    let durations = items
        .iter()
        .map(|item| item.duration.unwrap_or(0.0))
        .collect();
    let easings = items
        .iter()
        .map(|item| item.easing.clone().unwrap_or(Easing::Ease))
        .collect();
    let delays = items.iter().map(|item| item.delay.unwrap_or(0.0)).collect();
    let counts = items.iter().map(|item| item.count.unwrap_or(1.0)).collect();
    let directions = items
        .iter()
        .map(|item| item.direction.unwrap_or(AnimationDirection::Normal))
        .collect();
    let fills = items
        .iter()
        .map(|item| item.fill.unwrap_or(FillMode::None))
        .collect();
    let plays = items
        .iter()
        .map(|item| item.play.unwrap_or(PlayState::Running))
        .collect();
    out.push((
        P::AnimationName,
        Spec::Motion(MotionSpec::Names(List::new(names))),
    ));
    out.push((
        P::AnimationDuration,
        Spec::Motion(MotionSpec::Times(List::new(durations))),
    ));
    out.push((
        P::AnimationTimingFunction,
        Spec::Motion(MotionSpec::Easings(List::new(easings))),
    ));
    out.push((
        P::AnimationDelay,
        Spec::Motion(MotionSpec::Times(List::new(delays))),
    ));
    out.push((
        P::AnimationIterationCount,
        Spec::Motion(MotionSpec::Counts(List::new(counts))),
    ));
    out.push((
        P::AnimationDirection,
        Spec::Motion(MotionSpec::Directions(List::new(directions))),
    ));
    out.push((
        P::AnimationFillMode,
        Spec::Motion(MotionSpec::Fills(List::new(fills))),
    ));
    out.push((
        P::AnimationPlayState,
        Spec::Motion(MotionSpec::PlayStates(List::new(plays))),
    ));
    true
}

// ----- serialization -----

fn push_time(out: &mut String, ms: f64) {
    push_number(out, ms / 1000.0);
    out.push('s');
}

fn push_identifier(out: &mut String, name: &str) {
    crate::var::serialize_identifier(name, out);
}

fn push_string(out: &mut String, text: &str) {
    crate::var::serialize_string(text, out);
}

fn join<T>(out: &mut String, items: &[T], mut each: impl FnMut(&mut String, &T)) {
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        each(out, item);
    }
}

fn push_property(out: &mut String, item: &TransitionProperty) {
    match item {
        TransitionProperty::None => out.push_str("none"),
        TransitionProperty::All => out.push_str("all"),
        TransitionProperty::Name(name) => push_identifier(out, name),
    }
}

fn push_name(out: &mut String, item: &AnimationName) {
    match item {
        AnimationName::None => out.push_str("none"),
        AnimationName::Ident(name) => push_identifier(out, name),
        AnimationName::String(text) => push_string(out, text),
    }
}

fn push_count(out: &mut String, count: f64) {
    if count == f64::INFINITY {
        out.push_str("infinite");
    } else {
        push_number(out, count);
    }
}

/// The computed value of a motion property (a longhand, or the
/// `transition` and `animation` shorthands) as CSSOM serializes it, or
/// `None` for any other name.
pub(crate) fn serialize(motion: &Motion, name: &str) -> Option<String> {
    let mut out = String::new();
    match name {
        "transition-property" => join(&mut out, &motion.transition_property, push_property),
        "transition-duration" => join(&mut out, &motion.transition_duration, |o, t| {
            push_time(o, *t)
        }),
        "transition-timing-function" => {
            join(&mut out, &motion.transition_timing_function, |o, e| {
                e.to_css(o)
            })
        }
        "transition-delay" => join(&mut out, &motion.transition_delay, |o, t| push_time(o, *t)),
        "transition-behavior" => join(&mut out, &motion.transition_behavior, |o, b| {
            o.push_str(b.as_css())
        }),
        "animation-name" => join(&mut out, &motion.animation_name, push_name),
        "animation-duration" => join(&mut out, &motion.animation_duration, |o, t| {
            push_time(o, *t)
        }),
        "animation-timing-function" => join(&mut out, &motion.animation_timing_function, |o, e| {
            e.to_css(o)
        }),
        "animation-delay" => join(&mut out, &motion.animation_delay, |o, t| push_time(o, *t)),
        "animation-iteration-count" => join(&mut out, &motion.animation_iteration_count, |o, n| {
            push_count(o, *n)
        }),
        "animation-direction" => join(&mut out, &motion.animation_direction, |o, d| {
            o.push_str(d.as_css())
        }),
        "animation-fill-mode" => join(&mut out, &motion.animation_fill_mode, |o, f| {
            o.push_str(f.as_css())
        }),
        "animation-play-state" => join(&mut out, &motion.animation_play_state, |o, p| {
            o.push_str(p.as_css())
        }),
        "transition" => {
            let count = motion.transition_property.len();
            for index in 0..count {
                if index > 0 {
                    out.push_str(", ");
                }
                let property = &motion.transition_property[index];
                push_property(&mut out, property);
                out.push(' ');
                push_time(&mut out, motion.transition_duration.cyclic(index).copied()?);
                out.push(' ');
                motion
                    .transition_timing_function
                    .cyclic(index)?
                    .to_css(&mut out);
                out.push(' ');
                push_time(&mut out, motion.transition_delay.cyclic(index).copied()?);
                let behavior = motion.transition_behavior.cyclic(index).copied()?;
                if behavior != TransitionBehavior::Normal {
                    out.push(' ');
                    out.push_str(behavior.as_css());
                }
            }
        }
        "animation" => {
            let count = motion.animation_name.len();
            for index in 0..count {
                if index > 0 {
                    out.push_str(", ");
                }
                push_time(&mut out, motion.animation_duration.cyclic(index).copied()?);
                out.push(' ');
                motion
                    .animation_timing_function
                    .cyclic(index)?
                    .to_css(&mut out);
                out.push(' ');
                push_time(&mut out, motion.animation_delay.cyclic(index).copied()?);
                out.push(' ');
                push_count(
                    &mut out,
                    motion.animation_iteration_count.cyclic(index).copied()?,
                );
                out.push(' ');
                out.push_str(motion.animation_direction.cyclic(index)?.as_css());
                out.push(' ');
                out.push_str(motion.animation_fill_mode.cyclic(index)?.as_css());
                out.push(' ');
                out.push_str(motion.animation_play_state.cyclic(index)?.as_css());
                out.push(' ');
                push_name(&mut out, &motion.animation_name[index]);
            }
        }
        _ => return None,
    }
    Some(out)
}
