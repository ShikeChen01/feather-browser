//! Presentational hints: the HTML attributes that stand for CSS
//! declarations (HTML standard, "Rendering"). Hints that are plain
//! attribute selectors are rules in `ua.css`; the ones here need the
//! attribute's value parsed (`width="50%"`, `bgcolor=#fc0`, `border=1`).
//!
//! The cascade treats the declarations as an author rule of specificity
//! zero placed before all other author rules (CSS Cascade 4, section 6.4).

use std::fmt::Write;
use std::sync::Arc;

use feather_dom::{Atom, Document, NodeId, QuirksMode, atom};

use crate::calc::SpecLen;
use crate::color::parse_legacy_color;
use crate::parse;
use crate::properties::{PropertyId, PropertyName, Spec, SpecColor};
use crate::selector::{html_name, parent_element};
use crate::values::{BorderStyle, CounterList, CounterValue, Rgba, WhiteSpace};

fn is_ascii_whitespace(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0C' | '\r' | ' ')
}

/// HTML "rules for parsing non-negative integers" (section 2.3.4.2).
pub(crate) fn non_negative_integer(input: &str) -> Option<u32> {
    integer(input).and_then(|value| u32::try_from(value).ok())
}

/// HTML "rules for parsing integers" (section 2.3.4.1), saturating.
pub(crate) fn integer(input: &str) -> Option<i64> {
    let rest = input.trim_start_matches(is_ascii_whitespace);
    let (negative, rest) = match rest.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, rest.strip_prefix('+').unwrap_or(rest)),
    };
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if digits == 0 {
        return None;
    }
    let mut value: i64 = 0;
    for byte in rest[..digits].bytes() {
        value = value
            .saturating_mul(10)
            .saturating_add(i64::from(byte - b'0'));
    }
    Some(if negative { -value } else { value })
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Dimension {
    Length(f32),
    Percent(f32),
}

/// HTML "rules for parsing dimension values" (section 2.3.4.4).
pub(crate) fn dimension(input: &str) -> Option<Dimension> {
    let rest = input.trim_start_matches(is_ascii_whitespace);
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if digits == 0 {
        return None;
    }
    let mut value: f64 = 0.0;
    for byte in rest[..digits].bytes() {
        value = value * 10.0 + f64::from(byte - b'0');
    }
    let mut rest = &rest[digits..];
    if let Some(fraction) = rest.strip_prefix('.') {
        let digits = fraction.len()
            - fraction
                .trim_start_matches(|c: char| c.is_ascii_digit())
                .len();
        let mut divisor = 1.0;
        for byte in fraction[..digits].bytes() {
            divisor *= 10.0;
            value += f64::from(byte - b'0') / divisor;
        }
        // A dot without digits after it ends the number.
        rest = &fraction[digits..];
    }
    let value = crate::values::clean(value as f32);
    Some(if rest.starts_with('%') {
        Dimension::Percent(value)
    } else {
        Dimension::Length(value)
    })
}

/// HTML "rules for parsing nonzero dimension values" (section 2.3.4.5).
pub(crate) fn nonzero_dimension(input: &str) -> Option<Dimension> {
    dimension(input)
        .filter(|value| !matches!(value, Dimension::Length(v) | Dimension::Percent(v) if *v == 0.0))
}

/// HTML "rules for parsing a legacy font size" (section 15.3.4): the
/// index of the keyword in [`parse::FONT_SIZE_KEYWORDS`].
pub(crate) fn legacy_font_size(input: &str) -> Option<u8> {
    let rest = input.trim_start_matches(is_ascii_whitespace);
    let (relative, rest) = match rest.strip_prefix('+') {
        Some(rest) => (1, rest),
        None => match rest.strip_prefix('-') {
            Some(rest) => (-1, rest),
            None => (0, rest),
        },
    };
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if digits == 0 {
        return None;
    }
    let mut value: i64 = 0;
    for byte in rest[..digits].bytes() {
        value = value
            .saturating_mul(10)
            .saturating_add(i64::from(byte - b'0'));
    }
    let value = match relative {
        1 => value.saturating_add(3),
        -1 => 3 - value,
        _ => value,
    };
    // 1 is x-small, 3 medium, 7 xxx-large: the keyword table's own indices.
    Some(value.clamp(1, 7) as u8)
}

fn px(value: f32) -> Spec {
    Spec::Len(SpecLen::Px(value))
}

fn dimension_spec(value: Dimension) -> Spec {
    Spec::Len(match value {
        Dimension::Length(length) => SpecLen::Px(length),
        Dimension::Percent(percent) => SpecLen::Percent(percent),
    })
}

const BORDER_WIDTHS: [PropertyId; 4] = [
    PropertyId::BorderTopWidth,
    PropertyId::BorderRightWidth,
    PropertyId::BorderBottomWidth,
    PropertyId::BorderLeftWidth,
];

const BORDER_STYLES: [PropertyId; 4] = [
    PropertyId::BorderTopStyle,
    PropertyId::BorderRightStyle,
    PropertyId::BorderBottomStyle,
    PropertyId::BorderLeftStyle,
];

const BORDER_COLORS: [PropertyId; 4] = [
    PropertyId::BorderTopColor,
    PropertyId::BorderRightColor,
    PropertyId::BorderBottomColor,
    PropertyId::BorderLeftColor,
];

const PADDINGS: [PropertyId; 4] = [
    PropertyId::PaddingTop,
    PropertyId::PaddingRight,
    PropertyId::PaddingBottom,
    PropertyId::PaddingLeft,
];

/// Reads attributes and writes down what it read, so that two elements
/// with the same `key` are known to have the same hints.
struct Reader<'a> {
    doc: &'a Document,
    key: &'a mut String,
    out: &'a mut Vec<(PropertyId, Spec)>,
    /// The document's base address, for `background`.
    base: Option<&'a feather_url::Url>,
}

impl<'a> Reader<'a> {
    fn get(&mut self, node: NodeId, name: Atom) -> Option<&'a str> {
        let value = self.doc.attribute(node, name)?;
        // The length keeps a value from running into the next entry.
        let _ = write!(
            self.key,
            "{}={}:{};",
            self.doc.atom_str(name),
            value.len(),
            value
        );
        Some(value)
    }

    /// An attribute whose name has no constant in `feather_dom::atom`.
    fn get_named(&mut self, node: NodeId, name: &str) -> Option<&'a str> {
        let atom = self.doc.lookup_atom(name)?;
        self.get(node, atom)
    }

    fn all(&mut self, ids: [PropertyId; 4], spec: Spec) {
        for id in ids {
            self.out.push((id, spec.clone()));
        }
    }

    fn color(&mut self, node: NodeId, name: Atom, id: PropertyId) {
        if let Some(color) = self.get(node, name).and_then(parse_legacy_color) {
            self.out.push((id, Spec::Color(SpecColor::Rgba(color))));
        }
    }

    /// `background`: the address of a background image, "parsed relative
    /// to the element's node document" when its address is known.
    fn background(&mut self, node: NodeId) {
        if let Some(address) = self.get(node, atom::BACKGROUND)
            && !address.is_empty()
        {
            // The base decides what the hint is, so it is part of the key.
            if let Some(base) = self.base {
                let _ = write!(self.key, "@{};", base.href().len());
            }
            self.out.push((
                PropertyId::BackgroundImage,
                Spec::Url(parse::resolve_url(self.base, address)),
            ));
        }
    }

    /// A hint that sets one counter: `list-item value`.
    fn list_item(&mut self, id: PropertyId, value: i64) {
        let value = value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        self.out.push((
            id,
            Spec::Counters(CounterList::new(vec![CounterValue {
                name: Arc::from("list-item"),
                value,
            }])),
        ));
    }

    fn dimension(&mut self, node: NodeId, name: Atom, id: PropertyId, allow_zero: bool) {
        let parsed = self.get(node, name).and_then(if allow_zero {
            dimension
        } else {
            nonzero_dimension
        });
        if let Some(value) = parsed {
            self.out.push((id, dimension_spec(value)));
        }
    }

    /// `hspace` and `vspace`.
    fn spacing(&mut self, node: NodeId) {
        if let Some(value) = self.get(node, atom::HSPACE).and_then(dimension) {
            self.out
                .push((PropertyId::MarginLeft, dimension_spec(value)));
            self.out
                .push((PropertyId::MarginRight, dimension_spec(value)));
        }
        if let Some(value) = self.get(node, atom::VSPACE).and_then(dimension) {
            self.out
                .push((PropertyId::MarginTop, dimension_spec(value)));
            self.out
                .push((PropertyId::MarginBottom, dimension_spec(value)));
        }
    }

    /// `width` and `height` of an image-like element, and the aspect
    /// ratio the two give when both are plain numbers.
    fn replaced_size(&mut self, node: NodeId, sizes: bool, ratio: bool) {
        let width = self.get(node, atom::WIDTH).and_then(dimension);
        let height = self.get(node, atom::HEIGHT).and_then(dimension);
        if sizes {
            if let Some(width) = width {
                self.out.push((PropertyId::Width, dimension_spec(width)));
            }
            if let Some(height) = height {
                self.out.push((PropertyId::Height, dimension_spec(height)));
            }
        }
        if ratio
            && let (Some(Dimension::Length(width)), Some(Dimension::Length(height))) =
                (width, height)
        {
            let value = width / height;
            let value = (value.is_finite() && value > 0.0).then_some(value);
            self.out
                .push((PropertyId::AspectRatio, Spec::Ratio(true, value)));
        }
    }

    /// `border` on an image: a solid border of that many pixels.
    fn image_border(&mut self, node: NodeId) {
        if let Some(width) = self.get(node, atom::BORDER).and_then(non_negative_integer)
            && width > 0
        {
            self.all(BORDER_WIDTHS, px(width as f32));
            self.all(BORDER_STYLES, Spec::Kw(BorderStyle::Solid as u8));
        }
    }
}

/// The table a cell belongs to, when the cell is where a cell should be:
/// `table > tr > td` or `table > thead|tbody|tfoot > tr > td`.
fn table_of(doc: &Document, cell: NodeId) -> Option<NodeId> {
    let row = parent_element(doc, cell)?;
    if html_name(doc, row)? != atom::TR {
        return None;
    }
    let above = parent_element(doc, row)?;
    let name = html_name(doc, above)?;
    if name == atom::TABLE {
        return Some(above);
    }
    if name != atom::THEAD && name != atom::TBODY && name != atom::TFOOT {
        return None;
    }
    let table = parent_element(doc, above)?;
    (html_name(doc, table)? == atom::TABLE).then_some(table)
}

/// The document's body element: "the first child of the document element
/// that is a body element, if there is one, and the document element is
/// an html element" (Quirks Mode Standard, section 2.2).
pub(crate) fn body_element(doc: &Document) -> Option<NodeId> {
    let root = doc
        .children(doc.root())
        .find(|child| doc.element_name(*child).is_some())?;
    if html_name(doc, root)? != atom::HTML {
        return None;
    }
    doc.children(root)
        .find(|child| html_name(doc, *child) == Some(atom::BODY))
}

/// What the `link`, `vlink` and `alink` attributes of the document's
/// `body` make of the system colours `LinkText`, `VisitedText` and
/// `ActiveText`: "the user agent is expected to use the resulting color
/// as the value of the 'LinkText' system color for the element's node
/// document" (HTML, section 15.3.2).
pub(crate) fn link_colors(doc: &Document) -> [Option<Rgba>; 3] {
    let Some(body) = body_element(doc) else {
        return [None; 3];
    };
    [atom::LINK, atom::VLINK, atom::ALINK]
        .map(|name| doc.attribute(body, name).and_then(parse_legacy_color))
}

/// Appends the presentational hints of the HTML element `node` (whose
/// local name is `tag`) to `out`, and to `key` a text that is equal for
/// two elements only if their hints are. `base` is the document's base
/// address, if it is known.
pub(crate) fn collect(
    doc: &Document,
    node: NodeId,
    tag: Atom,
    base: Option<&feather_url::Url>,
    key: &mut String,
    out: &mut Vec<(PropertyId, Spec)>,
) {
    use PropertyId as P;
    // Only these elements have hints that are not in ua.css.
    let known = [
        atom::BODY,
        atom::FONT,
        atom::TABLE,
        atom::THEAD,
        atom::TBODY,
        atom::TFOOT,
        atom::TR,
        atom::TD,
        atom::TH,
        atom::COL,
        atom::HR,
        atom::IMG,
        atom::IFRAME,
        atom::EMBED,
        atom::OBJECT,
        atom::VIDEO,
        atom::CANVAS,
        atom::INPUT,
        atom::MARQUEE,
        atom::OL,
        atom::LI,
    ];
    if !known.contains(&tag) {
        return;
    }
    let is_cell = tag == atom::TD || tag == atom::TH;
    if !is_cell && doc.attributes(node).is_empty() {
        return;
    }
    key.push_str(doc.atom_str(tag));
    key.push(';');
    let mut r = Reader {
        doc,
        key,
        out,
        base,
    };
    if tag == atom::BODY {
        // "If the body element has a marginheight attribute set, then let
        // value be the value of that attribute; otherwise, if [it] has a
        // topmargin attribute set ..."
        let top = r
            .get(node, atom::MARGINHEIGHT)
            .or_else(|| r.get_named(node, "topmargin"));
        let bottom = r
            .get(node, atom::MARGINHEIGHT)
            .or_else(|| r.get_named(node, "bottommargin"));
        let left = r
            .get(node, atom::MARGINWIDTH)
            .or_else(|| r.get_named(node, "leftmargin"));
        let right = r
            .get(node, atom::MARGINWIDTH)
            .or_else(|| r.get_named(node, "rightmargin"));
        for (value, id) in [
            (top, P::MarginTop),
            (right, P::MarginRight),
            (bottom, P::MarginBottom),
            (left, P::MarginLeft),
        ] {
            if let Some(width) = value.and_then(non_negative_integer) {
                r.out.push((id, px(width as f32)));
            }
        }
        r.color(node, atom::BGCOLOR, P::BackgroundColor);
        r.color(node, atom::TEXT, P::Color);
        r.background(node);
    } else if tag == atom::FONT {
        r.color(node, atom::COLOR, P::Color);
        if let Some(face) = r.get(node, atom::FACE) {
            // "the user agent is expected to treat the attribute as a
            // presentational hint setting the element's 'font-family'
            // property to the attribute's value".
            let list = feather_css::parse_component_value_list(face);
            parse::parse_value(
                PropertyName::Longhand(P::FontFamily),
                list.slice(),
                &list.arena,
                r.out,
            );
        }
        if let Some(size) = r.get(node, atom::SIZE).and_then(legacy_font_size) {
            r.out.push((P::FontSize, Spec::Kw(size)));
        }
    } else if tag == atom::TABLE {
        if let Some(spacing) = r
            .get(node, atom::CELLSPACING)
            .and_then(non_negative_integer)
        {
            let length = SpecLen::Px(spacing as f32);
            r.out.push((
                P::BorderSpacing,
                Spec::Pair(Box::new((length.clone(), length))),
            ));
        }
        r.dimension(node, atom::HEIGHT, P::Height, true);
        r.dimension(node, atom::WIDTH, P::Width, false);
        r.color(node, atom::BGCOLOR, P::BackgroundColor);
        r.background(node);
        if let Some(color) = r
            .get_named(node, "bordercolor")
            .and_then(parse_legacy_color)
        {
            r.all(BORDER_COLORS, Spec::Color(SpecColor::Rgba(color)));
        }
        if let Some(border) = r.get(node, atom::BORDER) {
            // "If the attribute is present but parsing [it] generates an
            // error, a default value of 1px is expected to be used".
            let width = non_negative_integer(border).unwrap_or(1);
            r.all(BORDER_WIDTHS, px(width as f32));
            if width != 0 {
                r.all(BORDER_STYLES, Spec::Kw(BorderStyle::Outset as u8));
            }
        }
    } else if is_cell {
        r.dimension(node, atom::WIDTH, P::Width, false);
        r.dimension(node, atom::HEIGHT, P::Height, false);
        r.color(node, atom::BGCOLOR, P::BackgroundColor);
        r.background(node);
        // "In quirks mode, a td element or a th element that has a nowrap
        // attribute but also has a width attribute whose value ... is
        // found to be a length ... is expected to have a presentational
        // hint setting the element's 'white-space' property to 'normal'".
        if doc.quirks_mode() == QuirksMode::Quirks
            && r.get(node, atom::NOWRAP).is_some()
            && matches!(
                r.get(node, atom::WIDTH).and_then(nonzero_dimension),
                Some(Dimension::Length(_))
            )
        {
            r.key.push('q');
            r.out
                .push((P::WhiteSpace, Spec::Kw(WhiteSpace::Normal as u8)));
        }
        if let Some(table) = table_of(doc, node) {
            r.key.push('^');
            if let Some(padding) = r
                .get(table, atom::CELLPADDING)
                .and_then(non_negative_integer)
            {
                r.all(PADDINGS, px(padding as f32));
            }
            if let Some(border) = r.get(table, atom::BORDER)
                && non_negative_integer(border) != Some(0)
            {
                r.all(BORDER_WIDTHS, px(1.0));
                r.all(BORDER_STYLES, Spec::Kw(BorderStyle::Inset as u8));
            }
        }
    } else if tag == atom::THEAD || tag == atom::TBODY || tag == atom::TFOOT || tag == atom::TR {
        r.dimension(node, atom::HEIGHT, P::Height, true);
        r.color(node, atom::BGCOLOR, P::BackgroundColor);
        r.background(node);
    } else if tag == atom::COL {
        r.dimension(node, atom::WIDTH, P::Width, true);
    } else if tag == atom::LI {
        // "the user agent is expected to use the parsed value value as a
        // presentational hint for the 'counter-set' property of the form
        // list-item value."
        if let Some(value) = r.get(node, atom::VALUE).and_then(integer) {
            r.list_item(P::CounterSet, value);
        }
    } else if tag == atom::OL {
        // "If value is an integer, then decrement value by 1 and return
        // list-item value." With `reversed` the hint is
        // `reversed(list-item)`, which `counter-reset` does not have
        // here: no hint then, and layout numbers the list itself.
        let reversed = r.get(node, atom::REVERSED).is_some();
        if let Some(start) = r.get(node, atom::START).and_then(integer)
            && !reversed
        {
            r.list_item(P::CounterReset, start.saturating_sub(1));
        }
    } else if tag == atom::HR {
        r.color(node, atom::COLOR, P::Color);
        let solid = r.get(node, atom::COLOR).is_some() | r.get(node, atom::NOSHADE).is_some();
        if let Some(size) = r.get(node, atom::SIZE).and_then(non_negative_integer) {
            if solid {
                r.all(BORDER_WIDTHS, px(size as f32 / 2.0));
            } else if size == 1 {
                r.out.push((P::BorderBottomWidth, px(0.0)));
            } else if size > 1 {
                r.out.push((P::Height, px((size - 2) as f32)));
            }
        }
        r.dimension(node, atom::WIDTH, P::Width, true);
    } else if tag == atom::MARQUEE {
        r.color(node, atom::BGCOLOR, P::BackgroundColor);
        r.dimension(node, atom::HEIGHT, P::Height, true);
        r.dimension(node, atom::WIDTH, P::Width, true);
        r.spacing(node);
    } else if tag == atom::INPUT {
        // Only the image button has the attributes of an image.
        let image = r
            .get(node, atom::TYPE)
            .is_some_and(|value| value.eq_ignore_ascii_case("image"));
        if image {
            r.replaced_size(node, true, true);
            r.spacing(node);
            r.image_border(node);
        }
    } else if tag == atom::CANVAS {
        r.replaced_size(node, false, true);
    } else {
        // img, iframe, embed, object, video.
        let ratio = tag == atom::IMG || tag == atom::VIDEO;
        r.replaced_size(node, true, ratio);
        if tag != atom::VIDEO && tag != atom::IFRAME {
            r.spacing(node);
        }
        if tag == atom::IMG || tag == atom::OBJECT {
            r.image_border(node);
        }
        if tag == atom::IFRAME
            && let Some(frame) = r.get(node, atom::FRAMEBORDER)
            && matches!(integer(frame), None | Some(0))
        {
            r.all(BORDER_WIDTHS, px(0.0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers() {
        assert_eq!(non_negative_integer("12"), Some(12));
        assert_eq!(non_negative_integer("  +7px"), Some(7));
        assert_eq!(non_negative_integer("-0"), Some(0));
        assert_eq!(non_negative_integer("-1"), None);
        assert_eq!(non_negative_integer(""), None);
        assert_eq!(non_negative_integer("x1"), None);
        assert_eq!(non_negative_integer("99999999999999999999999"), None);
        assert_eq!(integer("-12abc"), Some(-12));
        assert_eq!(integer("+"), None);
    }

    #[test]
    fn dimensions() {
        assert_eq!(dimension("100"), Some(Dimension::Length(100.0)));
        assert_eq!(dimension(" 50%"), Some(Dimension::Percent(50.0)));
        assert_eq!(dimension("12.5"), Some(Dimension::Length(12.5)));
        assert_eq!(dimension("12.5%"), Some(Dimension::Percent(12.5)));
        assert_eq!(dimension("12.%"), Some(Dimension::Percent(12.0)));
        assert_eq!(dimension("100px"), Some(Dimension::Length(100.0)));
        assert_eq!(dimension("1e3"), Some(Dimension::Length(1.0)));
        assert_eq!(dimension("0"), Some(Dimension::Length(0.0)));
        assert_eq!(dimension(""), None);
        assert_eq!(dimension(".5"), None);
        assert_eq!(dimension("-5"), None);
        assert_eq!(dimension("+5"), None);
        assert_eq!(dimension("auto"), None);
        assert_eq!(nonzero_dimension("0"), None);
        assert_eq!(nonzero_dimension("0%"), None);
        assert_eq!(nonzero_dimension("0.5"), Some(Dimension::Length(0.5)));
    }

    #[test]
    fn font_sizes() {
        // 1..7 are x-small, small, medium, large, x-large, xx-large,
        // xxx-large.
        assert_eq!(legacy_font_size("3"), Some(3));
        assert_eq!(legacy_font_size("1"), Some(1));
        assert_eq!(legacy_font_size("0"), Some(1));
        assert_eq!(legacy_font_size("7"), Some(7));
        assert_eq!(legacy_font_size("20"), Some(7));
        assert_eq!(legacy_font_size("+1"), Some(4));
        assert_eq!(legacy_font_size("+9"), Some(7));
        assert_eq!(legacy_font_size("-1"), Some(2));
        assert_eq!(legacy_font_size("-5"), Some(1));
        assert_eq!(legacy_font_size(" 4pt"), Some(4));
        assert_eq!(legacy_font_size("big"), None);
        assert_eq!(legacy_font_size(""), None);
        assert_eq!(parse::FONT_SIZE_KEYWORDS[3], "medium");
        assert_eq!(parse::FONT_SIZE_KEYWORDS[7], "xxx-large");
    }
}
