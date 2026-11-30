//! Typed event payloads: the attributes `UIEvent`, `MouseEvent`,
//! `KeyboardEvent`, `FocusEvent`, `InputEvent` (W3C UI Events) and
//! `CustomEvent` (WHATWG DOM §2.4) add to [`crate::Event`].
//!
//! Everything is plain data: targets are [`EventTargetId`]s, and the one
//! JavaScript value an event can carry (`CustomEvent.detail`) is an opaque
//! [`HostValue`] handle the binding owns and keeps alive.

use crate::events::EventTargetId;

/// The `EventInit` dictionary (WHATWG DOM §2.2): the flags every event
/// constructor takes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct EventInit {
    pub bubbles: bool,
    pub cancelable: bool,
    pub composed: bool,
}

impl EventInit {
    pub const fn new(bubbles: bool, cancelable: bool, composed: bool) -> Self {
        Self {
            bubbles,
            cancelable,
            composed,
        }
    }
}

/// Opaque handle for a script value stored by the embedder (a JS binding
/// keeps the value rooted while an event holding the handle is alive).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct HostValue(pub u64);

/// `UIEvent` attributes (UI Events §3.1).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct UiEventData {
    /// `view`: the `Window` the event belongs to, or `None` for `null`.
    pub view: Option<EventTargetId>,
    /// `detail`: for mouse events the click count, otherwise 0.
    pub detail: i32,
}

/// The modifier keys and locks of `EventModifierInit` (UI Events §3.2), as
/// bits.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Modifiers(pub u16);

impl Modifiers {
    pub const CTRL: u16 = 1 << 0;
    pub const SHIFT: u16 = 1 << 1;
    pub const ALT: u16 = 1 << 2;
    pub const META: u16 = 1 << 3;
    pub const ALT_GRAPH: u16 = 1 << 4;
    pub const CAPS_LOCK: u16 = 1 << 5;
    pub const FN: u16 = 1 << 6;
    pub const FN_LOCK: u16 = 1 << 7;
    pub const HYPER: u16 = 1 << 8;
    pub const NUM_LOCK: u16 = 1 << 9;
    pub const SCROLL_LOCK: u16 = 1 << 10;
    pub const SUPER: u16 = 1 << 11;
    pub const SYMBOL: u16 = 1 << 12;
    pub const SYMBOL_LOCK: u16 = 1 << 13;

    /// The `getModifierState()` key names, with their bits.
    pub const KEYS: [(&'static str, u16); 14] = [
        ("Control", Self::CTRL),
        ("Shift", Self::SHIFT),
        ("Alt", Self::ALT),
        ("Meta", Self::META),
        ("AltGraph", Self::ALT_GRAPH),
        ("CapsLock", Self::CAPS_LOCK),
        ("Fn", Self::FN),
        ("FnLock", Self::FN_LOCK),
        ("Hyper", Self::HYPER),
        ("NumLock", Self::NUM_LOCK),
        ("ScrollLock", Self::SCROLL_LOCK),
        ("Super", Self::SUPER),
        ("Symbol", Self::SYMBOL),
        ("SymbolLock", Self::SYMBOL_LOCK),
    ];

    pub const fn has(self, bit: u16) -> bool {
        self.0 & bit != 0
    }

    pub const fn with(self, bit: u16) -> Self {
        Self(self.0 | bit)
    }

    pub const fn ctrl_key(self) -> bool {
        self.has(Self::CTRL)
    }

    pub const fn shift_key(self) -> bool {
        self.has(Self::SHIFT)
    }

    pub const fn alt_key(self) -> bool {
        self.has(Self::ALT)
    }

    pub const fn meta_key(self) -> bool {
        self.has(Self::META)
    }

    /// `getModifierState(keyArg)`: case-sensitive key names, unknown names
    /// are `false`.
    pub fn get_modifier_state(self, key: &str) -> bool {
        Self::KEYS
            .iter()
            .find(|(name, _)| *name == key)
            .is_some_and(|&(_, bit)| self.has(bit))
    }
}

/// `MouseEvent.button` values (UI Events §3.4.1.1).
pub mod button {
    pub const PRIMARY: i16 = 0;
    pub const AUXILIARY: i16 = 1;
    pub const SECONDARY: i16 = 2;
    pub const BACK: i16 = 3;
    pub const FORWARD: i16 = 4;
}

/// `MouseEvent.buttons` bits.
pub mod buttons {
    pub const PRIMARY: u16 = 1;
    pub const SECONDARY: u16 = 2;
    pub const AUXILIARY: u16 = 4;
    pub const BACK: u16 = 8;
    pub const FORWARD: u16 = 16;
}

/// `MouseEvent` attributes (UI Events §3.4; `movementX/Y` from Pointer
/// Lock). Coordinates are CSS pixels. `pageX/Y`, `offsetX/Y` depend on
/// scrolling and layout, so the binding derives them (see
/// [`MouseEventData::page`]).
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct MouseEventData {
    pub ui: UiEventData,
    pub screen_x: f64,
    pub screen_y: f64,
    pub client_x: f64,
    pub client_y: f64,
    pub movement_x: f64,
    pub movement_y: f64,
    pub modifiers: Modifiers,
    pub button: i16,
    pub buttons: u16,
    pub related_target: Option<EventTargetId>,
}

impl MouseEventData {
    /// `x` / `y` (aliases of `clientX` / `clientY`).
    pub const fn xy(&self) -> (f64, f64) {
        (self.client_x, self.client_y)
    }

    /// `pageX` / `pageY` given the viewport's scroll position.
    pub fn page(&self, scroll_x: f64, scroll_y: f64) -> (f64, f64) {
        (self.client_x + scroll_x, self.client_y + scroll_y)
    }
}

/// `KeyboardEvent.location` values (UI Events §5.2.1.1).
pub mod key_location {
    pub const STANDARD: u32 = 0;
    pub const LEFT: u32 = 1;
    pub const RIGHT: u32 = 2;
    pub const NUMPAD: u32 = 3;
}

/// `KeyboardEvent` attributes (UI Events §5.2), including the legacy
/// `charCode` / `keyCode` (`which` is `keyCode` for key events).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct KeyboardEventData {
    pub ui: UiEventData,
    pub key: String,
    pub code: String,
    pub location: u32,
    pub modifiers: Modifiers,
    pub repeat: bool,
    pub is_composing: bool,
    pub char_code: u32,
    pub key_code: u32,
}

/// `FocusEvent` attributes (UI Events §3.3).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct FocusEventData {
    pub ui: UiEventData,
    pub related_target: Option<EventTargetId>,
}

/// `InputEvent` attributes (UI Events §4.1, Input Events Level 2
/// `inputType`). `dataTransfer` and `getTargetRanges()` are not modelled.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct InputEventData {
    pub ui: UiEventData,
    /// `data`: `None` is `null`.
    pub data: Option<String>,
    pub is_composing: bool,
    pub input_type: String,
}

/// `CustomEvent` attributes (WHATWG DOM §2.4).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct CustomEventData {
    /// `detail`: `None` is `null`; otherwise the binding's handle.
    pub detail: Option<HostValue>,
}

/// The interface-specific part of an [`crate::Event`].
#[derive(Clone, PartialEq, Debug, Default)]
pub enum EventPayload {
    /// A plain `Event`.
    #[default]
    None,
    Ui(UiEventData),
    Mouse(MouseEventData),
    Keyboard(KeyboardEventData),
    Focus(FocusEventData),
    Input(InputEventData),
    Custom(CustomEventData),
}

impl EventPayload {
    /// The WebIDL interface name.
    pub const fn interface_name(&self) -> &'static str {
        match self {
            Self::None => "Event",
            Self::Ui(_) => "UIEvent",
            Self::Mouse(_) => "MouseEvent",
            Self::Keyboard(_) => "KeyboardEvent",
            Self::Focus(_) => "FocusEvent",
            Self::Input(_) => "InputEvent",
            Self::Custom(_) => "CustomEvent",
        }
    }

    /// `UIEvent.view` / `UIEvent.detail` for any `UIEvent` subtype.
    pub fn ui(&self) -> Option<UiEventData> {
        match self {
            Self::Ui(d) => Some(*d),
            Self::Mouse(m) => Some(m.ui),
            Self::Keyboard(k) => Some(k.ui),
            Self::Focus(f) => Some(f.ui),
            Self::Input(i) => Some(i.ui),
            Self::None | Self::Custom(_) => None,
        }
    }

    /// `relatedTarget` of mouse and focus events.
    pub fn related_target(&self) -> Option<EventTargetId> {
        match self {
            Self::Mouse(m) => m.related_target,
            Self::Focus(f) => f.related_target,
            _ => None,
        }
    }

    /// Modifier state of mouse and keyboard events.
    pub fn modifiers(&self) -> Option<Modifiers> {
        match self {
            Self::Mouse(m) => Some(m.modifiers),
            Self::Keyboard(k) => Some(k.modifiers),
            _ => None,
        }
    }

    pub fn as_mouse(&self) -> Option<&MouseEventData> {
        match self {
            Self::Mouse(m) => Some(m),
            _ => None,
        }
    }

    pub fn as_keyboard(&self) -> Option<&KeyboardEventData> {
        match self {
            Self::Keyboard(k) => Some(k),
            _ => None,
        }
    }

    pub fn as_focus(&self) -> Option<&FocusEventData> {
        match self {
            Self::Focus(f) => Some(f),
            _ => None,
        }
    }

    pub fn as_input(&self) -> Option<&InputEventData> {
        match self {
            Self::Input(i) => Some(i),
            _ => None,
        }
    }

    pub fn as_custom(&self) -> Option<&CustomEventData> {
        match self {
            Self::Custom(c) => Some(c),
            _ => None,
        }
    }
}

/// Which payload interface the user agent uses for a trusted event type.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum UiEventKind {
    Mouse,
    Wheel,
    Keyboard,
    Focus,
    Input,
}

/// The `bubbles` / `cancelable` / `composed` flags and interface the UI
/// Events specification lists for a trusted event of `event_type` (the
/// tables in UI Events §3.3-§5.2 and the `wheel` table), or `None` for a
/// type it does not define.
pub fn ui_event_init(event_type: &str) -> Option<(EventInit, UiEventKind)> {
    use UiEventKind::*;
    let all = EventInit::new(true, true, true);
    Some(match event_type {
        "click" | "auxclick" | "contextmenu" | "dblclick" | "mousedown" | "mouseup"
        | "mousemove" | "mouseover" | "mouseout" => (all, Mouse),
        "mouseenter" | "mouseleave" => (EventInit::new(false, false, false), Mouse),
        "wheel" => (all, Wheel),
        "keydown" | "keyup" | "keypress" => (all, Keyboard),
        "focus" | "blur" => (EventInit::new(false, false, true), Focus),
        "focusin" | "focusout" => (EventInit::new(true, false, true), Focus),
        "beforeinput" => (all, Input),
        "input" => (EventInit::new(true, false, true), Input),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::Event;

    #[test]
    fn modifier_state_and_names() {
        let m = Modifiers::default()
            .with(Modifiers::CTRL)
            .with(Modifiers::CAPS_LOCK);
        assert!(m.ctrl_key() && !m.shift_key() && !m.alt_key() && !m.meta_key());
        assert!(m.get_modifier_state("Control"));
        assert!(m.get_modifier_state("CapsLock"));
        assert!(!m.get_modifier_state("control"), "case-sensitive");
        assert!(!m.get_modifier_state("Accel"));
    }

    #[test]
    fn payload_accessors() {
        let mouse = MouseEventData {
            ui: UiEventData {
                view: Some(EventTargetId::Window),
                detail: 2,
            },
            client_x: 10.0,
            client_y: 20.0,
            button: button::SECONDARY,
            buttons: buttons::SECONDARY,
            related_target: Some(EventTargetId::Document),
            ..Default::default()
        };
        assert_eq!(mouse.page(5.0, 100.0), (15.0, 120.0));
        let (init, kind) = ui_event_init("dblclick").unwrap_or_default_ui();
        assert_eq!(kind, UiEventKind::Mouse);
        let ev = Event::trusted_with_payload("dblclick", init, EventPayload::Mouse(mouse), 1.0);
        assert!(ev.bubbles && ev.cancelable && ev.composed && ev.is_trusted);
        assert_eq!(ev.interface_name(), "MouseEvent");
        assert_eq!(ev.payload.ui().map(|u| u.detail), Some(2));
        assert_eq!(ev.payload.related_target(), Some(EventTargetId::Document));
        let key = KeyboardEventData {
            key: "a".into(),
            code: "KeyA".into(),
            location: key_location::STANDARD,
            modifiers: Modifiers(Modifiers::SHIFT),
            ..Default::default()
        };
        let ev = Event::with_payload("keydown", EventInit::new(true, true, true), EventPayload::Keyboard(key));
        assert!(!ev.is_trusted);
        assert_eq!(ev.payload.as_keyboard().map(|k| k.code.as_str()), Some("KeyA"));
        assert_eq!(ev.payload.modifiers().map(Modifiers::shift_key), Some(true));
        let custom = Event::with_payload(
            "my-event",
            EventInit::default(),
            EventPayload::Custom(CustomEventData {
                detail: Some(HostValue(7)),
            }),
        );
        assert_eq!(custom.interface_name(), "CustomEvent");
        assert_eq!(custom.payload.as_custom().and_then(|c| c.detail), Some(HostValue(7)));
        assert_eq!(custom.payload.ui(), None);
        assert_eq!(Event::new("x").interface_name(), "Event");
    }

    #[test]
    fn ui_event_defaults_table() {
        let (focus, _) = ui_event_init("focus").unwrap_or_default_ui();
        assert_eq!(focus, EventInit::new(false, false, true));
        let (focusin, _) = ui_event_init("focusin").unwrap_or_default_ui();
        assert_eq!(focusin, EventInit::new(true, false, true));
        let (enter, _) = ui_event_init("mouseenter").unwrap_or_default_ui();
        assert_eq!(enter, EventInit::new(false, false, false));
        let (input, kind) = ui_event_init("input").unwrap_or_default_ui();
        assert_eq!((input, kind), (EventInit::new(true, false, true), UiEventKind::Input));
        assert!(ui_event_init("load").is_none());
    }

    trait OrDefault {
        fn unwrap_or_default_ui(self) -> (EventInit, UiEventKind);
    }

    impl OrDefault for Option<(EventInit, UiEventKind)> {
        fn unwrap_or_default_ui(self) -> (EventInit, UiEventKind) {
            self.unwrap_or((EventInit::default(), UiEventKind::Input))
        }
    }
}
