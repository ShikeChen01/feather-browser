//! `<text>`, `<tspan>` and `<textPath>` laid out into glyph outlines.
//!
//! Characters get the `x`, `y`, `dx`, `dy` and `rotate` of the nearest
//! element that gives a value for them (SVG 2 "resolve character
//! positioning"); a run of characters without any of those, from one text
//! node, is shaped as a whole by `feather-gfx` (kerning, ligatures,
//! fallback fonts), and any other character on its own. An absolute `x`
//! or `y` starts a text chunk, which `text-anchor` moves; the
//! `dominant-baseline` (or `alignment-baseline`) moves glyphs from the
//! alphabetic baseline using the font's metrics. Characters in a
//! `<textPath>` are placed one by one along the path at the middle of
//! their advance, turned to its direction; those past either end are not
//! drawn.

use std::collections::HashMap;
use std::rc::Rc;

use feather_gfx::{Font, FontDesc, PathCommand, RunOptions};

use crate::paint::{Baseline, ComputedStyle, Display, Length, TextAnchor};
use crate::path::{Path, PathSegment, Point};
use crate::transform::Transform;
use crate::{RenderOptions, SvgDocument, SvgNodeKind, TextPos};

/// Most characters laid out in one `<text>` element.
const MAX_CHARS: usize = 32_768;
/// Most separately shaped pieces in one `<text>` element.
const MAX_PIECES: usize = 16_384;
/// Most fonts kept while one document is drawn.
const MAX_FONTS: usize = 64;

/// The fonts made while drawing one document.
pub(crate) struct FontCache<'a> {
    fonts: HashMap<(String, u64, u16, bool), Option<Font>>,
    options: &'a RenderOptions<'a>,
}

impl<'a> FontCache<'a> {
    pub(crate) fn new(options: &'a RenderOptions<'a>) -> Self {
        Self {
            fonts: HashMap::new(),
            options,
        }
    }

    fn font(&mut self, style: &ComputedStyle) -> Option<Font> {
        let size = style.font_size;
        if !(size > 0.0 && size.is_finite()) {
            return None;
        }
        let families = if style.font_family.is_empty() {
            vec!["serif".to_owned()]
        } else {
            style.font_family.clone()
        };
        let key = (
            families.join(","),
            size.to_bits(),
            style.font_weight,
            style.font_italic,
        );
        if let Some(f) = self.fonts.get(&key) {
            return f.clone();
        }
        if self.fonts.len() >= MAX_FONTS {
            self.fonts.clear();
        }
        let desc = FontDesc::new(&families, size as f32)
            .weight(style.font_weight.clamp(1, 999))
            .italic(style.font_italic);
        let font = match self.options.fonts {
            Some(lib) => Font::with_library(&desc, lib).ok(),
            None => Font::new(&desc).ok(),
        };
        self.fonts.insert(key, font.clone());
        font
    }
}

/// One laid-out piece of text: its glyphs in the text element's user space.
pub(crate) struct Piece {
    /// The text run node it came from (whose computed style paints it).
    pub run: u32,
    pub style: Rc<ComputedStyle>,
    pub path: Path,
}

/// A character waiting to be placed.
struct Char {
    c: char,
    run: u32,
    style: Rc<ComputedStyle>,
    x: Option<f64>,
    y: Option<f64>,
    dx: f64,
    dy: f64,
    rotate: f64,
    /// Index into `paths` when inside a `<textPath>`.
    on_path: Option<usize>,
    /// The `<textPath>` begins at this character.
    path_start: bool,
    hidden: bool,
}

/// A flattened `<textPath>` path with its cumulative lengths.
struct PathTrack {
    points: Vec<Point>,
    lengths: Vec<f64>,
    start_offset: f64,
}

impl PathTrack {
    fn total(&self) -> f64 {
        self.lengths.last().copied().unwrap_or(0.0)
    }

    /// The point and direction (radians) at distance `d`, if on the path.
    fn at(&self, d: f64) -> Option<(Point, f64)> {
        if self.points.len() < 2 || d < 0.0 || d > self.total() {
            return None;
        }
        let i = match self.lengths.binary_search_by(|l| l.total_cmp(&d)) {
            Ok(i) => i.max(1),
            Err(i) => i.max(1),
        }
        .min(self.points.len() - 1);
        let (a, b) = (self.points[i - 1], self.points[i]);
        let seg = self.lengths[i] - self.lengths[i - 1];
        let t = if seg > 0.0 {
            (d - self.lengths[i - 1]) / seg
        } else {
            0.0
        };
        Some((
            Point::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t),
            (b.y - a.y).atan2(b.x - a.x),
        ))
    }
}

/// Lays out the `<text>` element `text_idx` whose computed style is `style`.
pub(crate) fn layout(
    doc: &SvgDocument,
    text_idx: u32,
    style: &ComputedStyle,
    viewport: (f64, f64),
    fonts: &mut FontCache<'_>,
) -> Vec<Piece> {
    let (vw, vh) = viewport;
    let mut chars: Vec<Char> = Vec::new();
    let mut tracks: Vec<PathTrack> = Vec::new();

    // Walk the subtree in document order with an explicit stack.
    enum Step {
        Enter(u32, Rc<ComputedStyle>, bool),
        Leave,
    }
    let mut contexts: Vec<(usize, &TextPos)> = Vec::new();
    let mut ctx_owner: Vec<bool> = Vec::new();
    let mut stack: Vec<Step> = Vec::new();
    let root_style = Rc::new(style.clone());
    let push_children = |stack: &mut Vec<Step>, idx: u32, st: &Rc<ComputedStyle>, hidden: bool| {
        let mut kids = Vec::new();
        let mut c = doc.nodes[idx as usize].first_child;
        while let Some(k) = c {
            kids.push(k);
            c = doc.nodes.get(k as usize).and_then(|n| n.next_sibling);
        }
        for &k in kids.iter().rev() {
            stack.push(Step::Enter(k, Rc::clone(st), hidden));
        }
    };
    if let SvgNodeKind::Text(pos) = &doc.nodes[text_idx as usize].kind {
        contexts.push((0, pos));
    }
    push_children(&mut stack, text_idx, &root_style, false);
    let mut current_path: Vec<usize> = Vec::new();
    let mut path_pending = false;

    while let Some(step) = stack.pop() {
        let (idx, parent_style, parent_hidden) = match step {
            Step::Leave => {
                if ctx_owner.pop() == Some(true) {
                    contexts.pop();
                }
                continue;
            }
            Step::Enter(i, s, h) => (i, s, h),
        };
        if idx == END_PATH {
            current_path.pop();
            continue;
        }
        let Some(node) = doc.nodes.get(idx as usize) else {
            continue;
        };
        match &node.kind {
            SvgNodeKind::TextRun(text) => {
                for c in text.chars() {
                    if chars.len() >= MAX_CHARS {
                        break;
                    }
                    let i = chars.len();
                    let pick = |f: fn(&TextPos) -> &Vec<Length>| -> Option<Length> {
                        contexts
                            .iter()
                            .rev()
                            .find_map(|(start, p)| f(p).get(i - start).copied())
                    };
                    let rotate = contexts.iter().rev().find_map(|(start, p)| {
                        (!p.rotate.is_empty())
                            .then(|| p.rotate[(i - start).min(p.rotate.len() - 1)])
                    });
                    chars.push(Char {
                        c,
                        run: idx,
                        style: Rc::clone(&parent_style),
                        x: pick(|p| &p.x).map(|l| l.resolve(vw)),
                        y: pick(|p| &p.y).map(|l| l.resolve(vh)),
                        dx: pick(|p| &p.dx).map_or(0.0, |l| l.resolve(vw)),
                        dy: pick(|p| &p.dy).map_or(0.0, |l| l.resolve(vh)),
                        rotate: rotate.unwrap_or(0.0),
                        on_path: current_path.last().copied(),
                        path_start: std::mem::take(&mut path_pending),
                        hidden: parent_hidden,
                    });
                }
            }
            SvgNodeKind::TSpan(pos) | SvgNodeKind::Text(pos) => {
                let st = Rc::new(group_opacity(
                    parent_style.inherit_and_apply(doc.style_of(node.style_idx)),
                ));
                if st.display == Display::None || !node.condition {
                    continue;
                }
                contexts.push((chars.len(), pos));
                ctx_owner.push(true);
                stack.push(Step::Leave);
                push_children(&mut stack, idx, &st, parent_hidden);
            }
            SvgNodeKind::TextPath(def) => {
                let st = Rc::new(group_opacity(
                    parent_style.inherit_and_apply(doc.style_of(node.style_idx)),
                ));
                if st.display == Display::None {
                    continue;
                }
                // The path: `path` attribute, else the referenced element's.
                let track = def
                    .path
                    .clone()
                    .filter(|p| !p.is_empty())
                    .map(|p| (p, Transform::IDENTITY, None))
                    .or_else(|| {
                        let target = *doc.id_map.get(def.href.as_deref()?)?;
                        let tnode = doc.nodes.get(target as usize)?;
                        let SvgNodeKind::Shape(shape) = &tnode.kind else {
                            return None;
                        };
                        let geom = doc.style_of(tnode.style_idx).geometry.as_deref();
                        let tf = doc
                            .style_of(tnode.style_idx)
                            .css_transform
                            .unwrap_or(tnode.transform);
                        Some((shape.to_path(viewport, geom), tf, tnode.path_length))
                    })
                    .and_then(|(p, tf, pl)| track_of(&p, tf, def.start_offset, pl));
                // A textPath without a valid path draws nothing.
                let hidden = parent_hidden || track.is_none();
                if let Some(t) = track {
                    tracks.push(t);
                    current_path.push(tracks.len() - 1);
                    path_pending = true;
                } else {
                    current_path.push(usize::MAX);
                }
                // Pop the path when leaving: a marker step.
                ctx_owner.push(false);
                stack.push(Step::Leave);
                stack.push(Step::Enter(END_PATH, Rc::clone(&st), hidden));
                push_children(&mut stack, idx, &st, hidden);
            }
            _ => {}
        }
    }
    place(chars, &tracks, fonts)
}

/// Folds the `opacity` of a `<tspan>` or `<textPath>` into the paint
/// opacities its glyphs inherit (exact unless fill and stroke overlap).
fn group_opacity(mut style: ComputedStyle) -> ComputedStyle {
    let o = style.opacity.clamp(0.0, 1.0);
    if o < 1.0 {
        style.fill_opacity *= o;
        style.stroke_opacity *= o;
        style.opacity = 1.0;
    }
    style
}

/// The sentinel step that ends a `<textPath>`.
const END_PATH: u32 = u32::MAX;

fn track_of(
    path: &Path,
    tf: Transform,
    start: Length,
    path_length: Option<f64>,
) -> Option<PathTrack> {
    let mut transformed = Path::new();
    for seg in &path.segments {
        let t = |p: Point| {
            let (x, y) = tf.apply(p.x, p.y);
            Point::new(x, y)
        };
        transformed.segments.push(match *seg {
            PathSegment::MoveTo(p) => PathSegment::MoveTo(t(p)),
            PathSegment::LineTo(p) => PathSegment::LineTo(t(p)),
            PathSegment::QuadTo(a, b) => PathSegment::QuadTo(t(a), t(b)),
            PathSegment::CubicTo(a, b, c) => PathSegment::CubicTo(t(a), t(b), t(c)),
            PathSegment::Close => PathSegment::Close,
        });
    }
    let subs = transformed.flatten(0.05);
    let mut points: Vec<Point> = Vec::new();
    // Points that begin a subpath: the jump to them adds no length.
    let mut jumps: Vec<usize> = Vec::new();
    for sp in subs {
        jumps.push(points.len());
        points.extend(sp.points.iter().copied());
        if sp.closed
            && let Some(&f) = sp.points.first()
        {
            points.push(f);
        }
    }
    if points.len() < 2 {
        return None;
    }
    let mut lengths = Vec::with_capacity(points.len());
    let mut acc = 0.0;
    lengths.push(0.0);
    for (i, w) in points.windows(2).enumerate() {
        if jumps.binary_search(&(i + 1)).is_err() {
            acc += (w[1].x - w[0].x).hypot(w[1].y - w[0].y);
        }
        lengths.push(acc);
    }
    let total = acc;
    let start_offset = match start {
        Length::Percent(p) => p / 100.0 * total,
        Length::Px(v) => match path_length {
            Some(pl) if pl > 0.0 => v * total / pl,
            _ => v,
        },
    };
    Some(PathTrack {
        points,
        lengths,
        start_offset,
    })
}

/// How far glyphs move down from the alphabetic baseline.
fn baseline_shift(font: &Font, style: &ComputedStyle) -> f64 {
    let m = font.metrics();
    let (asc, desc, xh) = (
        f64::from(m.ascent),
        f64::from(m.descent),
        f64::from(m.x_height),
    );
    match style.alignment_baseline.unwrap_or(style.dominant_baseline) {
        Baseline::Alphabetic => 0.0,
        Baseline::Middle => xh * 0.5,
        Baseline::Central => (asc - desc) * 0.5,
        Baseline::Hanging => asc * 0.8,
        Baseline::TextTop => asc,
        Baseline::TextBottom | Baseline::Ideographic => -desc,
        Baseline::Mathematical => asc * 0.5,
    }
}

fn outline_to_path(cmds: &[PathCommand], tf: Transform, out: &mut Path) {
    let t = |x: f32, y: f32| {
        let (a, b) = tf.apply(f64::from(x), f64::from(y));
        Point::new(a, b)
    };
    for cmd in cmds {
        out.segments.push(match *cmd {
            PathCommand::MoveTo(x, y) => PathSegment::MoveTo(t(x, y)),
            PathCommand::LineTo(x, y) => PathSegment::LineTo(t(x, y)),
            PathCommand::CubicTo(a, b, c, d, e, f) => {
                PathSegment::CubicTo(t(a, b), t(c, d), t(e, f))
            }
            PathCommand::Close => PathSegment::Close,
        });
    }
}

/// Where a shaped piece goes.
enum Placement {
    /// At `(x, y)`, turned by `rotate` degrees.
    Straight { x: f64, y: f64, rotate: f64 },
    /// Along `tracks[track]` from distance `dist`, `dy` across it.
    OnPath { track: usize, dist: f64, dy: f64 },
}

/// A shaped piece before anchoring.
struct Laid {
    run: u32,
    style: Rc<ComputedStyle>,
    outline: Vec<PathCommand>,
    placement: Placement,
    advance: f64,
    shift: f64,
    chunk: usize,
    hidden: bool,
}

impl Laid {
    /// Start of its advance along the chunk's direction.
    fn start(&self) -> f64 {
        match self.placement {
            Placement::Straight { x, .. } => x,
            Placement::OnPath { dist, .. } => dist,
        }
    }
}

fn options_for(style: &ComputedStyle) -> RunOptions {
    RunOptions {
        letter_spacing: style.letter_spacing as f32,
        word_spacing: style.word_spacing as f32,
        ..RunOptions::default()
    }
}

fn place(chars: Vec<Char>, tracks: &[PathTrack], fonts: &mut FontCache<'_>) -> Vec<Piece> {
    let mut laid: Vec<Laid> = Vec::new();
    let mut chunks: Vec<TextAnchor> = Vec::new();
    let (mut cx, mut cy) = (0.0f64, 0.0f64);
    let mut path_dist = 0.0f64;
    let mut i = 0usize;
    let mut buf = String::new();
    while i < chars.len() && laid.len() < MAX_PIECES {
        let first = &chars[i];
        let track = first.on_path.filter(|&p| p < tracks.len());
        if first.path_start
            && let Some(t) = track
        {
            path_dist = tracks[t].start_offset;
            cy = 0.0;
            chunks.push(first.style.text_anchor);
        }
        if track.is_none() {
            if first.x.is_some() || first.y.is_some() || chunks.is_empty() {
                chunks.push(first.style.text_anchor);
            }
            if let Some(x) = first.x {
                cx = x;
            }
            if let Some(y) = first.y {
                cy = y;
            }
            cx += first.dx;
        } else {
            path_dist += first.dx;
        }
        cy += first.dy;
        // Extend the piece over following characters of the same run with
        // no positioning of their own (not on a path, not rotated).
        let mut j = i + 1;
        if track.is_none() && first.rotate == 0.0 {
            while j < chars.len() {
                let c = &chars[j];
                if c.run != first.run
                    || c.x.is_some()
                    || c.y.is_some()
                    || c.dx != 0.0
                    || c.dy != 0.0
                    || c.rotate != 0.0
                    || c.on_path.is_some()
                {
                    break;
                }
                j += 1;
            }
        }
        buf.clear();
        buf.extend(chars[i..j].iter().map(|c| c.c));
        let style = Rc::clone(&first.style);
        let hidden = first.hidden;
        let rotate = first.rotate;
        let run = first.run;
        i = j;
        let Some(font) = fonts.font(&style) else {
            continue;
        };
        let Ok(shaped) = font.outline(&buf, &options_for(&style)) else {
            continue;
        };
        let advance = f64::from(shaped.width);
        let shift = baseline_shift(&font, &style);
        let placement = match track {
            Some(t) => {
                let p = Placement::OnPath {
                    track: t,
                    dist: path_dist,
                    dy: cy,
                };
                path_dist += advance;
                p
            }
            None => {
                let p = Placement::Straight {
                    x: cx,
                    y: cy,
                    rotate,
                };
                cx += advance;
                p
            }
        };
        laid.push(Laid {
            run,
            style,
            outline: shaped.outline,
            placement,
            advance,
            shift,
            chunk: chunks.len().saturating_sub(1),
            hidden,
        });
    }

    // text-anchor: each chunk moves back by all or half of its extent.
    let mut extents: Vec<(f64, f64)> = vec![(f64::INFINITY, f64::NEG_INFINITY); chunks.len()];
    for l in &laid {
        if let Some(e) = extents.get_mut(l.chunk) {
            let s = l.start();
            e.0 = e.0.min(s.min(s + l.advance));
            e.1 = e.1.max(s.max(s + l.advance));
        }
    }
    let mut out: Vec<Piece> = Vec::with_capacity(laid.len());
    for l in laid {
        if l.hidden {
            continue;
        }
        let anchor = chunks.get(l.chunk).copied().unwrap_or_default();
        let (lo, hi) = extents.get(l.chunk).copied().unwrap_or((0.0, 0.0));
        let width = if hi >= lo { hi - lo } else { 0.0 };
        let dx = match anchor {
            TextAnchor::Start => 0.0,
            TextAnchor::Middle => -width * 0.5,
            TextAnchor::End => -width,
        };
        let mut path = Path::new();
        match l.placement {
            Placement::Straight { x, y, rotate } => {
                let tf = Transform::translate(x + dx, y)
                    .multiply(Transform::rotate(rotate))
                    .multiply(Transform::translate(0.0, l.shift));
                outline_to_path(&l.outline, tf, &mut path);
            }
            Placement::OnPath { track, dist, dy } => {
                let mid = dist + dx + l.advance * 0.5;
                if let Some((pt, angle)) = tracks.get(track).and_then(|t| t.at(mid)) {
                    let tf = Transform::translate(pt.x, pt.y)
                        .multiply(Transform::rotate(angle.to_degrees()))
                        .multiply(Transform::translate(-l.advance * 0.5, dy + l.shift));
                    outline_to_path(&l.outline, tf, &mut path);
                }
            }
        }
        // Merge with the previous piece of the same run.
        if let Some(last) = out.last_mut()
            && last.run == l.run
        {
            last.path.segments.extend(path.segments);
            continue;
        }
        out.push(Piece {
            run: l.run,
            style: l.style,
            path,
        });
    }
    out
}
