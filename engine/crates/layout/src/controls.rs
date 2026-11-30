//! Form controls and `<canvas>` as replaced boxes.
//!
//! A text field, checkbox, radio button, push button, `<select>`,
//! `<textarea>` or range slider is laid out as one replaced box with an
//! intrinsic size (HTML 15.5 leaves the look to the user agent), so sizing,
//! flex and grid items, borders, backgrounds and hit testing work as for
//! any picture. What it shows comes from a [`FormState`] (the text typed,
//! the box ticked) or, for a page nobody uses, from its attributes, and is
//! drawn here into the display list.

use feather_dom::{Document, NodeId, atom};
use feather_forms::{
    FormState, InputType, is_disabled, is_select_multiple, option_text, select_display_size,
    select_options,
};
use feather_gfx::Color;
use feather_style::Rgba;

use crate::paint::{Cmd, DisplayList, RoundedRectCmd, to_color};

/// `LBox::b` of a replaced box drawn as a control is this plus the index of
/// the control in `Tree::controls` (0 is "no default size", 1 "300 by 150").
pub(crate) const CONTROL_BASE: u32 = 2;

/// Characters of a control's text that are kept for drawing.
const MAX_CONTROL_CHARS: usize = 20_000;

/// Options of a `<select>` that are measured and drawn.
const MAX_OPTIONS: usize = 1_000;

/// The largest intrinsic size of a control, in CSS pixels.
const MAX_CONTROL_SIZE: f32 = 8192.0;

/// The largest canvas, in CSS pixels (bigger `width`/`height` are clamped).
pub(crate) const MAX_CANVAS_SIZE: u32 = 8192;

const ACCENT: Rgba = Rgba::rgb(0x00, 0x75, 0xff);
const BORDER: Rgba = Rgba::rgb(0x76, 0x76, 0x76);
const MUTED: Rgba = Rgba::rgb(0xc5, 0xc5, 0xc5);
const PLACEHOLDER: Rgba = Rgba::rgb(0x75, 0x75, 0x75);
const SELECTION: Rgba = Rgba::rgb(0xb3, 0xd7, 0xff);
const TRACK: Rgba = Rgba::rgb(0xef, 0xef, 0xef);
const TRACK_BORDER: Rgba = Rgba::rgb(0xb2, 0xb2, 0xb2);
const ROW_SELECTED: Rgba = Rgba::rgb(0xce, 0xce, 0xce);
const WHITE: Rgba = Rgba::rgb(0xff, 0xff, 0xff);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ControlKind {
    /// A one-line text field (`text`, `password`, `email`, `number`, ...).
    Text,
    TextArea,
    Checkbox,
    Radio,
    /// `submit`, `reset`, `button` and `file` inputs: a centred label.
    Button,
    /// A drop-down `<select>`.
    Select,
    /// A `<select multiple>` or `<select size>` 2 or more.
    ListBox,
    Range,
}

/// What a control shows, read from the document and the form state.
pub(crate) struct Spec {
    pub kind: ControlKind,
    /// The value, the placeholder, the label or the option labels (one per
    /// line for a list box).
    pub text: String,
    pub placeholder: bool,
    pub checked: bool,
    pub indeterminate: bool,
    pub disabled: bool,
    pub focused: bool,
    /// Caret and selection, in characters of `text` (only when focused).
    pub caret: Option<u32>,
    pub selection: (u32, u32),
    /// Where a range slider's thumb is, 0 to 1.
    pub frac: f32,
    /// `size` of a text field, `cols` of a textarea.
    pub cols: u32,
    /// `rows` of a textarea, rows of a list box.
    pub rows: u32,
    /// Every option label of a `<select>`, for its width.
    pub options: Vec<String>,
    /// Selected rows of a list box.
    pub selected: Vec<u32>,
}

/// A control in the box tree, with its text measured.
#[derive(Clone, Debug)]
pub(crate) struct Control {
    pub kind: ControlKind,
    /// Intrinsic content-box size.
    pub width: f32,
    pub height: f32,
    /// The text: a range of `Tree::text`, and the first of its advances in
    /// `Tree::advances` (one per character).
    pub start: u32,
    pub len: u32,
    pub adv: u32,
    pub chars: u32,
    pub placeholder: bool,
    pub checked: bool,
    pub indeterminate: bool,
    pub disabled: bool,
    pub focused: bool,
    pub caret: Option<u32>,
    pub selection: (u32, u32),
    pub frac: f32,
    pub ascent: f32,
    pub descent: f32,
    pub selected: Vec<u32>,
}

impl Control {
    /// The height of one line of the control's text.
    pub(crate) fn line(&self) -> f32 {
        (self.ascent + self.descent).max(1.0)
    }

    /// The distance from the top of a content box `content_h` tall to the
    /// baseline of a one-line control's text, which is vertically centred;
    /// `None` for controls without a text baseline.
    pub(crate) fn baseline(&self, content_h: f32) -> Option<f32> {
        match self.kind {
            ControlKind::Text | ControlKind::Button | ControlKind::Select => {
                Some(((content_h - self.line()) / 2.0).max(0.0).round() + self.ascent)
            }
            ControlKind::TextArea | ControlKind::ListBox => Some(self.ascent),
            ControlKind::Checkbox | ControlKind::Radio | ControlKind::Range => None,
        }
    }
}

fn parse_uint(value: Option<&str>, default: u32, min: u32, max: u32) -> u32 {
    let Some(value) = value else {
        return default;
    };
    let digits: String = value
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .take(9)
        .collect();
    match digits.parse::<u32>() {
        Ok(0) | Err(_) => default,
        Ok(number) => number.clamp(min, max),
    }
}

fn parse_number(value: Option<&str>) -> Option<f64> {
    value
        .and_then(|text| text.trim().parse::<f64>().ok())
        .filter(|number| number.is_finite())
}

/// `text` cut to at most [`MAX_CONTROL_CHARS`] characters.
fn capped(mut text: String) -> String {
    if let Some((index, _)) = text.char_indices().nth(MAX_CONTROL_CHARS) {
        text.truncate(index);
    }
    text
}

fn chars_before(text: &str, byte: usize) -> u32 {
    let mut end = byte.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.get(..end).map_or(0, |s| s.chars().count()) as u32
}

/// What `node` shows as a control, or `None` if it is not one drawn here.
pub(crate) fn spec(
    doc: &Document,
    node: NodeId,
    forms: &FormState,
    focused: Option<NodeId>,
) -> Option<Spec> {
    let mut spec = Spec {
        kind: ControlKind::Text,
        text: String::new(),
        placeholder: false,
        checked: false,
        indeterminate: false,
        disabled: is_disabled(doc, node),
        focused: focused == Some(node),
        caret: None,
        selection: (0, 0),
        frac: 0.0,
        cols: 20,
        rows: 1,
        options: Vec::new(),
        selected: Vec::new(),
    };
    if doc.is_html_element(node, atom::TEXTAREA) {
        spec.kind = ControlKind::TextArea;
        spec.cols = parse_uint(doc.attribute(node, atom::COLS), 20, 1, 1000);
        spec.rows = parse_uint(doc.attribute(node, atom::ROWS), 2, 1, 1000);
        text_state(doc, node, forms, &mut spec);
        return Some(spec);
    }
    if doc.is_html_element(node, atom::SELECT) {
        let options = select_options(doc, node);
        spec.options = options
            .iter()
            .take(MAX_OPTIONS)
            .map(|&option| option_text(doc, option).replace(['\n', '\r'], " "))
            .collect();
        let selected = forms.selected_option_indices(doc, node);
        let size = select_display_size(doc, node);
        if is_select_multiple(doc, node) || size > 1 {
            spec.kind = ControlKind::ListBox;
            spec.rows = u32::try_from(size.clamp(1, 1000)).unwrap_or(4);
            spec.text = capped(spec.options.join("\n"));
            spec.selected = selected
                .into_iter()
                .filter_map(|index| u32::try_from(index).ok())
                .collect();
        } else {
            spec.kind = ControlKind::Select;
            spec.text = selected
                .first()
                .and_then(|&index| spec.options.get(index))
                .cloned()
                .unwrap_or_default();
        }
        return Some(spec);
    }
    if !doc.is_html_element(node, atom::INPUT) {
        return None;
    }
    match InputType::from_element(doc, node) {
        InputType::Hidden | InputType::Image => None,
        InputType::Checkbox | InputType::Radio => {
            spec.kind = if InputType::from_element(doc, node) == InputType::Checkbox {
                ControlKind::Checkbox
            } else {
                ControlKind::Radio
            };
            spec.checked = forms.is_checked(doc, node);
            spec.indeterminate =
                spec.kind == ControlKind::Checkbox && forms.is_indeterminate(node);
            Some(spec)
        }
        ty @ (InputType::Submit | InputType::Reset | InputType::Button | InputType::File) => {
            spec.kind = ControlKind::Button;
            spec.text = capped(match (ty, doc.attribute(node, atom::VALUE)) {
                (InputType::File, _) => "Choose File".to_owned(),
                (_, Some(value)) => value.replace(['\n', '\r'], ""),
                (InputType::Submit, None) => "Submit".to_owned(),
                (InputType::Reset, None) => "Reset".to_owned(),
                _ => String::new(),
            });
            Some(spec)
        }
        InputType::Range => {
            spec.kind = ControlKind::Range;
            let min = parse_number(doc.attribute(node, atom::MIN)).unwrap_or(0.0);
            let max = parse_number(doc.attribute(node, atom::MAX))
                .unwrap_or(100.0)
                .max(min);
            let value = parse_number(Some(&forms.value(doc, node))).unwrap_or((min + max) / 2.0);
            spec.frac = if max > min {
                (((value - min) / (max - min)).clamp(0.0, 1.0)) as f32
            } else {
                0.0
            };
            Some(spec)
        }
        _ => {
            spec.cols = parse_uint(doc.attribute(node, atom::SIZE), 20, 1, 1000);
            text_state(doc, node, forms, &mut spec);
            Some(spec)
        }
    }
}

/// The text, placeholder, caret and selection of a text field or textarea.
fn text_state(doc: &Document, node: NodeId, forms: &FormState, spec: &mut Spec) {
    let display = capped(forms.display_text(doc, node));
    if display.is_empty() {
        let placeholder = doc
            .attribute(node, atom::PLACEHOLDER)
            .map(|text| text.replace(['\n', '\r'], ""))
            .unwrap_or_default();
        if !placeholder.is_empty() {
            spec.text = capped(placeholder);
            spec.placeholder = true;
        }
    } else {
        spec.text = display;
    }
    if !spec.focused {
        return;
    }
    if spec.placeholder {
        spec.caret = Some(0);
        return;
    }
    let total = spec.text.chars().count() as u32;
    match forms.editor(node) {
        Some(editor) => {
            let value = editor.value();
            let (start, end) = editor.selection_range();
            let caret = chars_before(value, editor.caret()).min(total);
            spec.caret = Some(caret);
            spec.selection = (
                chars_before(value, start).min(total),
                chars_before(value, end).min(total),
            );
        }
        None => {
            spec.caret = Some(total);
            spec.selection = (total, total);
        }
    }
}

/// The intrinsic content size of a control from its measured text.
pub(crate) fn intrinsic(
    spec: &Spec,
    line: f32,
    zero_width: f32,
    text_width: f32,
    widest_option: f32,
) -> (f32, f32) {
    let clamp = |value: f32| {
        if value.is_finite() {
            value.clamp(0.0, MAX_CONTROL_SIZE)
        } else {
            0.0
        }
    };
    let (w, h) = match spec.kind {
        ControlKind::Text => (zero_width * spec.cols as f32, line),
        ControlKind::TextArea => (zero_width * spec.cols as f32, line * spec.rows as f32),
        ControlKind::Checkbox | ControlKind::Radio => (13.0, 13.0),
        ControlKind::Button => (text_width, line),
        ControlKind::Select => ((widest_option + 20.0).max(24.0), line),
        ControlKind::ListBox => ((widest_option + 8.0).max(24.0), line * spec.rows as f32),
        ControlKind::Range => (129.0, 16.0),
    };
    (clamp(w).ceil(), clamp(h).ceil())
}

// ----- drawing -----

struct Painter<'a> {
    list: &'a mut DisplayList,
}

impl Painter<'_> {
    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: Rgba) {
        if w > 0.0 && h > 0.0 {
            self.list.cmds.push(Cmd::Rect {
                x,
                y,
                w,
                h,
                color: to_color(color),
            });
        }
    }

    fn rounded(&mut self, rect: [f32; 4], radius: f32, color: Rgba) {
        if rect[2] <= 0.0 || rect[3] <= 0.0 {
            return;
        }
        let index = self.list.rounded_rects.len() as u32;
        self.list.rounded_rects.push(RoundedRectCmd {
            rect,
            radii: [radius; 4],
            color: to_color(color),
        });
        self.list.cmds.push(Cmd::RoundedRect(index));
    }

    fn ellipse(&mut self, x: f32, y: f32, w: f32, h: f32, color: Rgba) {
        if w > 0.0 && h > 0.0 {
            self.list.cmds.push(Cmd::Ellipse {
                x,
                y,
                w,
                h,
                color: to_color(color),
            });
        }
    }

    fn text(&mut self, font: u32, start: u32, len: u32, x: f32, baseline: f32, color: Color) {
        if len > 0 && color.a > 0 {
            self.list.cmds.push(Cmd::Text {
                font,
                start,
                len,
                x,
                baseline,
                color,
            });
        }
    }

    fn clip(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.list.cmds.push(Cmd::PushClip {
            x,
            y,
            w: w.max(0.0),
            h: h.max(0.0),
        });
    }

    fn unclip(&mut self) {
        self.list.cmds.push(Cmd::PopClip);
    }

    /// A line of small squares from `a` to `b`, `thickness` wide.
    fn stroke(&mut self, a: (f32, f32), b: (f32, f32), thickness: f32, color: Rgba) {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let length = (dx * dx + dy * dy).sqrt();
        if !length.is_finite() {
            return;
        }
        let steps = (length * 2.0).ceil().clamp(1.0, 200.0) as u32;
        for step in 0..=steps {
            let t = step as f32 / steps as f32;
            let (x, y) = (a.0 + dx * t, a.1 + dy * t);
            self.rect(
                x - thickness / 2.0,
                y - thickness / 2.0,
                thickness,
                thickness,
                color,
            );
        }
    }
}

/// Muted for a disabled control.
fn muted(color: Rgba, disabled: bool) -> Rgba {
    if disabled {
        Rgba::new(color.r, color.g, color.b, color.a / 2)
    } else {
        color
    }
}

/// What [`paint`] needs besides the control.
pub(crate) struct PaintInput<'a> {
    /// The page's text and advances (`Tree::text`, `Tree::advances`).
    pub text: &'a str,
    pub advances: &'a [f32],
    /// Content box: x, y, width, height.
    pub content: [f32; 4],
    pub color: Rgba,
    pub font: u32,
}

/// Draws `control` into `list`.
pub(crate) fn paint(list: &mut DisplayList, control: &Control, input: &PaintInput<'_>) {
    let mut p = Painter { list };
    let [x, y, w, h] = input.content;
    if !(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite()) || w <= 0.0 || h <= 0.0
    {
        return;
    }
    let text = input
        .text
        .get(control.start as usize..(control.start + control.len) as usize)
        .unwrap_or("");
    let advances = input
        .advances
        .get(control.adv as usize..(control.adv + control.chars) as usize)
        .unwrap_or(&[]);
    let text_color = if control.placeholder {
        PLACEHOLDER
    } else {
        muted(input.color, control.disabled)
    };
    match control.kind {
        ControlKind::Text => paint_text(&mut p, control, input, text, advances, text_color),
        ControlKind::TextArea | ControlKind::ListBox => {
            paint_lines(&mut p, control, input, text, advances, text_color)
        }
        ControlKind::Checkbox => paint_checkbox(&mut p, control, input.content),
        ControlKind::Radio => paint_radio(&mut p, control, input.content),
        ControlKind::Button | ControlKind::Select => {
            let width: f32 = advances.iter().sum();
            let chevron = if control.kind == ControlKind::Select {
                16.0
            } else {
                0.0
            };
            let room = (w - chevron).max(0.0);
            let tx = if control.kind == ControlKind::Button && width < room {
                x + ((room - width) / 2.0).round()
            } else {
                x
            };
            let baseline = y + control.baseline(h).unwrap_or(control.ascent);
            p.clip(x, y, room, h);
            p.text(
                input.font,
                control.start,
                control.len,
                tx,
                baseline,
                to_color(text_color),
            );
            p.unclip();
            if control.kind == ControlKind::Select {
                let color = muted(input.color, control.disabled);
                let (cx, cy) = (x + w - 8.0, y + (h / 2.0).round());
                p.stroke((cx - 4.0, cy - 2.0), (cx, cy + 2.0), 1.5, color);
                p.stroke((cx, cy + 2.0), (cx + 4.0, cy - 2.0), 1.5, color);
            }
        }
        ControlKind::Range => paint_range(&mut p, control, input.content),
    }
}

/// The x of the start of each character and of the end of the last.
fn positions(advances: &[f32]) -> Vec<f32> {
    let mut out = Vec::with_capacity(advances.len() + 1);
    let mut x = 0.0f32;
    out.push(0.0);
    for &advance in advances {
        x += if advance.is_finite() { advance } else { 0.0 };
        out.push(x);
    }
    out
}

/// Byte offset of each character of `text`, and of its end.
fn byte_offsets(text: &str) -> Vec<u32> {
    let mut out: Vec<u32> = text.char_indices().map(|(index, _)| index as u32).collect();
    out.push(text.len() as u32);
    out
}

fn paint_text(
    p: &mut Painter<'_>,
    control: &Control,
    input: &PaintInput<'_>,
    text: &str,
    advances: &[f32],
    color: Rgba,
) {
    let [x, y, w, h] = input.content;
    let xs = positions(advances);
    let at = |index: u32| xs.get(index as usize).copied().unwrap_or(0.0);
    let line = control.line();
    let top = y + ((h - line) / 2.0).max(0.0).round();
    let baseline = top + control.ascent;
    let caret_x = control.caret.map_or(0.0, at);
    // Keep the caret in view: the text scrolls left under it.
    let scroll = if control.focused && caret_x > w - 1.0 {
        caret_x - w + 1.0
    } else {
        0.0
    };
    let left = x - scroll;
    p.clip(x, y, w + 1.0, h);
    if control.focused && control.selection.0 < control.selection.1 {
        let (from, to) = (at(control.selection.0), at(control.selection.1));
        p.rect(left + from, top, to - from, line, SELECTION);
    }
    if !text.is_empty() {
        p.text(
            input.font,
            control.start,
            control.len,
            left,
            baseline,
            to_color(color),
        );
    }
    if control.focused
        && control.caret.is_some()
        && control.selection.0 == control.selection.1
    {
        let caret = muted(input.color, control.disabled);
        p.rect((left + caret_x).floor(), top, 1.0, line, caret);
    }
    p.unclip();
}

/// The lines of a textarea or list box: character ranges, broken at
/// newlines and (textarea) where a line is wider than `width`.
fn lines(text: &str, xs: &[f32], width: f32, wrap: bool) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut start = 0usize;
    let mut last_space: Option<usize> = None;
    let mut index = 0usize;
    while index < chars.len() {
        let ch = chars[index];
        if ch == '\n' {
            out.push((start as u32, index as u32));
            start = index + 1;
            last_space = None;
            index += 1;
            continue;
        }
        let right = xs.get(index + 1).copied().unwrap_or(0.0);
        let left = xs.get(start).copied().unwrap_or(0.0);
        if wrap && index > start && right - left > width {
            // Break after the last space on the line, or before this
            // character.
            let end = match last_space {
                Some(space) if space > start => space + 1,
                _ => index,
            };
            out.push((start as u32, end as u32));
            start = end;
            last_space = None;
            index = end;
            continue;
        }
        if ch == ' ' {
            last_space = Some(index);
        }
        index += 1;
    }
    out.push((start as u32, chars.len() as u32));
    out
}

fn paint_lines(
    p: &mut Painter<'_>,
    control: &Control,
    input: &PaintInput<'_>,
    text: &str,
    advances: &[f32],
    color: Rgba,
) {
    let [x, y, w, h] = input.content;
    let xs = positions(advances);
    let offsets = byte_offsets(text);
    let wrap = control.kind == ControlKind::TextArea && !control.placeholder;
    let rows = lines(text, &xs, w, wrap);
    let line = control.line();
    let visible = ((h / line).floor() as usize).max(1);
    // The line the caret is on scrolls into view.
    let caret_row = control.caret.map_or(0, |caret| {
        rows.iter()
            .rposition(|&(start, _)| start <= caret)
            .unwrap_or(0)
    });
    let first = if control.focused && caret_row >= visible {
        caret_row + 1 - visible
    } else {
        0
    };
    p.clip(x, y, w + 1.0, h);
    for (row, &(start, end)) in rows.iter().enumerate().skip(first).take(visible + 1) {
        let top = y + (row - first) as f32 * line;
        let base_x = xs.get(start as usize).copied().unwrap_or(0.0);
        let at = |index: u32| xs.get(index as usize).copied().unwrap_or(0.0) - base_x;
        if control.kind == ControlKind::ListBox
            && control.selected.contains(&(row as u32))
        {
            p.rect(x, top, w, line, ROW_SELECTED);
        }
        if control.kind == ControlKind::TextArea && control.focused {
            let (from, to) = (
                control.selection.0.max(start),
                control.selection.1.min(end),
            );
            if from < to {
                p.rect(x + at(from), top, at(to) - at(from), line, SELECTION);
            }
        }
        let byte_start = offsets.get(start as usize).copied().unwrap_or(0);
        let byte_end = offsets.get(end as usize).copied().unwrap_or(byte_start);
        // A line broken after a space draws without it.
        let mut draw_end = byte_end;
        if text.get(byte_start as usize..byte_end as usize).is_some_and(|s| s.ends_with(' ')) {
            draw_end = draw_end.saturating_sub(1).max(byte_start);
        }
        p.text(
            input.font,
            control.start + byte_start,
            draw_end - byte_start,
            x,
            top + control.ascent,
            to_color(color),
        );
        if control.kind == ControlKind::TextArea
            && control.focused
            && row == caret_row
            && control.selection.0 == control.selection.1
            && let Some(caret) = control.caret
        {
            let caret_color = muted(input.color, control.disabled);
            p.rect((x + at(caret)).floor(), top, 1.0, line, caret_color);
        }
    }
    p.unclip();
}

/// The square or circle a checkbox or radio button is drawn in.
fn glyph_box(content: [f32; 4]) -> [f32; 4] {
    let [x, y, w, h] = content;
    let size = w.min(h);
    [
        x + ((w - size) / 2.0).round(),
        y + ((h - size) / 2.0).round(),
        size,
        size,
    ]
}

fn paint_checkbox(p: &mut Painter<'_>, control: &Control, content: [f32; 4]) {
    let [x, y, s, _] = glyph_box(content);
    let k = s / 13.0;
    let on = control.checked || control.indeterminate;
    let (frame, fill) = match (on, control.disabled) {
        (true, false) => (ACCENT, ACCENT),
        (true, true) => (MUTED, MUTED),
        (false, false) => (BORDER, WHITE),
        (false, true) => (MUTED, WHITE),
    };
    p.rounded([x, y, s, s], 2.0 * k, frame);
    if fill != frame {
        p.rounded([x + k, y + k, s - 2.0 * k, s - 2.0 * k], 1.0 * k, fill);
    }
    if control.indeterminate {
        p.rect(x + 3.0 * k, y + 5.5 * k, 7.0 * k, 2.0 * k, WHITE);
    } else if control.checked {
        let t = (1.8 * k).max(1.0);
        p.stroke(
            (x + 3.0 * k, y + 6.5 * k),
            (x + 5.5 * k, y + 9.0 * k),
            t,
            WHITE,
        );
        p.stroke(
            (x + 5.5 * k, y + 9.0 * k),
            (x + 10.0 * k, y + 3.5 * k),
            t,
            WHITE,
        );
    }
}

fn paint_radio(p: &mut Painter<'_>, control: &Control, content: [f32; 4]) {
    let [x, y, s, _] = glyph_box(content);
    let k = s / 13.0;
    let ring = match (control.checked, control.disabled) {
        (true, false) => ACCENT,
        (_, true) => MUTED,
        (false, false) => BORDER,
    };
    p.ellipse(x, y, s, s, ring);
    let inset = if control.checked { 1.5 * k } else { k };
    p.ellipse(x + inset, y + inset, s - 2.0 * inset, s - 2.0 * inset, WHITE);
    if control.checked {
        let dot = 3.5 * k;
        p.ellipse(x + dot, y + dot, s - 2.0 * dot, s - 2.0 * dot, ring);
    }
}

fn paint_range(p: &mut Painter<'_>, control: &Control, content: [f32; 4]) {
    let [x, y, w, h] = content;
    let radius = (h.min(16.0) / 2.0).max(1.0);
    let mid = y + (h / 2.0).round();
    let accent = if control.disabled { MUTED } else { ACCENT };
    let track = [x + 2.0, mid - 2.0, (w - 4.0).max(0.0), 4.0];
    p.rounded(track, 2.0, TRACK_BORDER);
    p.rounded(
        [track[0] + 1.0, track[1] + 1.0, (track[2] - 2.0).max(0.0), 2.0],
        1.0,
        TRACK,
    );
    let span = (w - 2.0 * radius).max(0.0);
    let thumb = x + radius + span * control.frac.clamp(0.0, 1.0);
    p.rounded([track[0], track[1], (thumb - track[0]).max(0.0), 4.0], 2.0, accent);
    p.ellipse(thumb - radius, mid - radius, 2.0 * radius, 2.0 * radius, accent);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_breaking() {
        let text = "ab cd\nef";
        let xs = positions(&[10.0; 8]);
        assert_eq!(lines(text, &xs, 1000.0, true), vec![(0, 5), (6, 8)]);
        // Too narrow for "ab cd": breaks after the space.
        assert_eq!(lines(text, &xs, 35.0, true), vec![(0, 3), (3, 5), (6, 8)]);
        // Without wrapping only newlines break.
        assert_eq!(lines(text, &xs, 1.0, false), vec![(0, 5), (6, 8)]);
        // A single character wider than the box still makes progress.
        assert_eq!(lines("abc", &positions(&[50.0; 3]), 10.0, true).len(), 3);
        assert_eq!(lines("", &[0.0], 10.0, true), vec![(0, 0)]);
    }

    #[test]
    fn attribute_numbers() {
        assert_eq!(parse_uint(Some("5"), 20, 1, 1000), 5);
        assert_eq!(parse_uint(Some(" 0"), 20, 1, 1000), 20);
        assert_eq!(parse_uint(Some("x"), 20, 1, 1000), 20);
        assert_eq!(parse_uint(Some("99999999999"), 20, 1, 1000), 1000);
        assert_eq!(parse_uint(None, 2, 1, 1000), 2);
        assert_eq!(chars_before("héllo", 3), 2);
        assert_eq!(chars_before("héllo", 2), 1);
        assert_eq!(chars_before("héllo", 99), 5);
    }
}
