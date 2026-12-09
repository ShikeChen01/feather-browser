//! Interpolation of computed values (CSS Values 4 section 3, CSS
//! Transitions 1 section 9, CSS Transforms 1 section 9, CSS Backgrounds 3
//! section 7.2, CSS Color 4 section 12).
//!
//! [`Animate::animate`] gives the value a fraction `p` of the way from
//! `a` to `b` (`p` may leave [0, 1] with an easing that overshoots), or
//! `None` when the two values cannot be interpolated and the property
//! animates discretely between them.

use std::sync::Arc;

use crate::motion::List;
use crate::values::*;

/// What some interpolations need besides the two values: the `color` of
/// each end, for `currentcolor`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Mix {
    pub from_color: Rgba,
    pub to_color: Rgba,
}

#[cfg(test)]
impl Mix {
    pub(crate) const NONE: Mix = Mix {
        from_color: Rgba::BLACK,
        to_color: Rgba::BLACK,
    };
}

pub(crate) trait Animate: Sized {
    fn animate(a: &Self, b: &Self, p: f64, mix: &Mix) -> Option<Self>;
}

fn lerp(a: f64, b: f64, p: f64) -> f64 {
    a + (b - a) * p
}

fn lerp32(a: f32, b: f32, p: f64) -> f32 {
    clean(lerp(f64::from(a), f64::from(b), p) as f32)
}

/// Values that only animate discretely.
macro_rules! discrete {
    ($($t:ty),* $(,)?) => {$(
        impl Animate for $t {
            fn animate(_: &Self, _: &Self, _: f64, _: &Mix) -> Option<Self> {
                None
            }
        }
    )*};
}

discrete!(
    Arc<[FontFamily]>,
    FontStyle,
    FontVariantCaps,
    TextAlign,
    TextTransform,
    WhiteSpace,
    WordBreak,
    OverflowWrap,
    Direction,
    Cursor,
    PointerEvents,
    UserSelect,
    ListStyleType,
    ListStylePosition,
    ListStyleImage,
    BorderCollapse,
    CaptionSide,
    EmptyCells,
    WritingMode,
    TextOrientation,
    TextCombineUpright,
    Quotes,
    Display,
    Position,
    Float,
    Clear,
    Overflow,
    TableLayout,
    UnicodeBidi,
    PageBreak,
    PageBreakInside,
    Containment,
    ContainerType,
    BoxSizing,
    BorderStyle,
    BackgroundImage,
    TextDecorationLine,
    TextDecorationStyle,
    TextOverflow,
    OutlineStyle,
    ObjectFit,
    ImageRendering,
    Content,
    BackgroundRepeat,
    BackgroundAttachment,
    BackgroundBox,
    FilterList,
    ClipPath,
    CounterList,
    FlexDirection,
    FlexWrap,
    JustifyContent,
    AlignItems,
    AlignContent,
    GridTrackList,
    GridTemplateAreas,
    GridAutoTracks,
    GridAutoFlow,
    GridLine,
);

impl<T> Animate for List<T> {
    fn animate(_: &Self, _: &Self, _: f64, _: &Mix) -> Option<Self> {
        None
    }
}

impl Animate for f32 {
    fn animate(a: &Self, b: &Self, p: f64, _: &Mix) -> Option<Self> {
        Some(lerp32(*a, *b, p))
    }
}

/// `font-weight`: a number from 1 to 1000.
impl Animate for u16 {
    fn animate(a: &Self, b: &Self, p: f64, _: &Mix) -> Option<Self> {
        Some(
            lerp(f64::from(*a), f64::from(*b), p)
                .round()
                .clamp(1.0, 1000.0) as u16,
        )
    }
}

/// Integers (`order`, `orphans`, `widows`) round to the nearest.
impl Animate for i32 {
    fn animate(a: &Self, b: &Self, p: f64, _: &Mix) -> Option<Self> {
        let value = lerp(f64::from(*a), f64::from(*b), p).round();
        Some(value.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32)
    }
}

impl Animate for (f32, f32) {
    fn animate(a: &Self, b: &Self, p: f64, _: &Mix) -> Option<Self> {
        Some((lerp32(a.0, b.0, p), lerp32(a.1, b.1, p)))
    }
}

impl Animate for ZIndex {
    fn animate(a: &Self, b: &Self, p: f64, mix: &Mix) -> Option<Self> {
        match (a, b) {
            (ZIndex::Index(x), ZIndex::Index(y)) => {
                Some(ZIndex::Index(i32::animate(x, y, p, mix)?))
            }
            _ => None,
        }
    }
}

impl Animate for LineHeight {
    fn animate(a: &Self, b: &Self, p: f64, _: &Mix) -> Option<Self> {
        match (a, b) {
            (LineHeight::Number(x), LineHeight::Number(y)) => {
                Some(LineHeight::Number(lerp32(*x, *y, p).max(0.0)))
            }
            (LineHeight::Px(x), LineHeight::Px(y)) => {
                Some(LineHeight::Px(lerp32(*x, *y, p).max(0.0)))
            }
            _ => None,
        }
    }
}

/// The visibility rule of CSS Transitions 1 section 9: between the ends
/// the value is `visible` if either end is.
impl Animate for Visibility {
    fn animate(a: &Self, b: &Self, p: f64, _: &Mix) -> Option<Self> {
        if a == b {
            return Some(*a);
        }
        if *a != Visibility::Visible && *b != Visibility::Visible {
            return None;
        }
        Some(if p <= 0.0 {
            *a
        } else if p >= 1.0 {
            *b
        } else {
            Visibility::Visible
        })
    }
}

// ----- colours -----

/// Premultiplied sRGB, as for legacy colours (CSS Color 4 section 12.3).
fn mix_rgba(a: Rgba, b: Rgba, p: f64) -> Rgba {
    let channel = |value: u8| f64::from(value) / 255.0;
    let (aa, ba) = (channel(a.a), channel(b.a));
    let alpha = lerp(aa, ba, p).clamp(0.0, 1.0);
    let to_byte = |value: f64| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    if alpha <= 0.0 {
        return Rgba::TRANSPARENT;
    }
    let premultiplied = |x: u8, y: u8| lerp(channel(x) * aa, channel(y) * ba, p) / alpha;
    Rgba::new(
        to_byte(premultiplied(a.r, b.r)),
        to_byte(premultiplied(a.g, b.g)),
        to_byte(premultiplied(a.b, b.b)),
        to_byte(alpha),
    )
}

impl Animate for Rgba {
    fn animate(a: &Self, b: &Self, p: f64, _: &Mix) -> Option<Self> {
        Some(mix_rgba(*a, *b, p))
    }
}

impl Animate for Color {
    fn animate(a: &Self, b: &Self, p: f64, mix: &Mix) -> Option<Self> {
        if *a == Color::CurrentColor && *b == Color::CurrentColor {
            return Some(Color::CurrentColor);
        }
        let from = a.resolve(mix.from_color);
        let to = b.resolve(mix.to_color);
        Some(Color::Rgba(mix_rgba(from, to, p)))
    }
}

// ----- lengths -----

fn node_of(value: &LengthPercentage) -> CalcNode {
    match value {
        LengthPercentage::Px(px) => CalcNode::Px(*px),
        LengthPercentage::Percent(percent) => CalcNode::Percent(*percent),
        LengthPercentage::Calc(node) => (**node).clone(),
    }
}

/// `a * (1 - p) + b * p` for lengths and percentages: a plain length or
/// percentage when both are of that kind, a `calc()` otherwise.
pub(crate) fn mix_length(a: &LengthPercentage, b: &LengthPercentage, p: f64) -> LengthPercentage {
    match (a, b) {
        (LengthPercentage::Px(x), LengthPercentage::Px(y)) => {
            LengthPercentage::Px(lerp32(*x, *y, p))
        }
        (LengthPercentage::Percent(x), LengthPercentage::Percent(y)) => {
            LengthPercentage::Percent(lerp32(*x, *y, p))
        }
        _ => {
            let q = (1.0 - p) as f32;
            let r = p as f32;
            let scaled = |node: CalcNode, factor: f32| match node {
                CalcNode::Px(px) => CalcNode::Px(clean(px * factor)),
                CalcNode::Percent(percent) => CalcNode::Percent(clean(percent * factor)),
                other => CalcNode::Scale(factor, Box::new(other)),
            };
            let (from, to) = (scaled(node_of(a), q), scaled(node_of(b), r));
            // Simple terms are summed by kind.
            let (mut px, mut percent) = (0.0f32, 0.0f32);
            let mut others = Vec::new();
            for node in [from, to] {
                match node {
                    CalcNode::Px(value) => px += value,
                    CalcNode::Percent(value) => percent += value,
                    other => others.push(other),
                }
            }
            if others.is_empty() && percent == 0.0 {
                return LengthPercentage::Px(clean(px));
            }
            let mut terms = vec![CalcNode::Px(clean(px)), CalcNode::Percent(clean(percent))];
            terms.extend(others);
            LengthPercentage::Calc(Arc::new(CalcNode::Sum(terms.into_boxed_slice())))
        }
    }
}

impl Animate for LengthPercentage {
    fn animate(a: &Self, b: &Self, p: f64, _: &Mix) -> Option<Self> {
        Some(mix_length(a, b, p))
    }
}

fn as_length(value: &LengthPercentageAuto) -> Option<LengthPercentage> {
    match value {
        LengthPercentageAuto::Auto => None,
        LengthPercentageAuto::Px(px) => Some(LengthPercentage::Px(*px)),
        LengthPercentageAuto::Percent(percent) => Some(LengthPercentage::Percent(*percent)),
        LengthPercentageAuto::Calc(node) => Some(LengthPercentage::Calc(node.clone())),
    }
}

impl Animate for LengthPercentageAuto {
    fn animate(a: &Self, b: &Self, p: f64, _: &Mix) -> Option<Self> {
        Some(mix_length(&as_length(a)?, &as_length(b)?, p).into())
    }
}

fn size_length(value: &Size) -> Option<LengthPercentage> {
    match value {
        Size::Px(px) => Some(LengthPercentage::Px(*px)),
        Size::Percent(percent) => Some(LengthPercentage::Percent(*percent)),
        Size::Calc(node) => Some(LengthPercentage::Calc(node.clone())),
        _ => None,
    }
}

impl Animate for Size {
    fn animate(a: &Self, b: &Self, p: f64, _: &Mix) -> Option<Self> {
        Some(mix_length(&size_length(a)?, &size_length(b)?, p).into())
    }
}

impl Animate for MaxSize {
    fn animate(a: &Self, b: &Self, p: f64, _: &Mix) -> Option<Self> {
        let length = |value: &MaxSize| match value {
            MaxSize::Px(px) => Some(LengthPercentage::Px(*px)),
            MaxSize::Percent(percent) => Some(LengthPercentage::Percent(*percent)),
            MaxSize::Calc(node) => Some(LengthPercentage::Calc(node.clone())),
            _ => None,
        };
        Some(match mix_length(&length(a)?, &length(b)?, p) {
            LengthPercentage::Px(px) => MaxSize::Px(px),
            LengthPercentage::Percent(percent) => MaxSize::Percent(percent),
            LengthPercentage::Calc(node) => MaxSize::Calc(node),
        })
    }
}

impl Animate for VerticalAlign {
    fn animate(a: &Self, b: &Self, p: f64, _: &Mix) -> Option<Self> {
        match (a, b) {
            (VerticalAlign::Offset(x), VerticalAlign::Offset(y)) => {
                Some(VerticalAlign::Offset(mix_length(x, y, p)))
            }
            _ => None,
        }
    }
}

impl Animate for Gap {
    fn animate(a: &Self, b: &Self, p: f64, _: &Mix) -> Option<Self> {
        match (a, b) {
            (Gap::Length(x), Gap::Length(y)) => Some(Gap::Length(mix_length(x, y, p))),
            _ => None,
        }
    }
}

impl Animate for FlexBasis {
    fn animate(a: &Self, b: &Self, p: f64, mix: &Mix) -> Option<Self> {
        match (a, b) {
            (FlexBasis::Size(x), FlexBasis::Size(y)) => {
                Some(FlexBasis::Size(Size::animate(x, y, p, mix)?))
            }
            _ => None,
        }
    }
}

impl Animate for crate::computed::CornerRadius {
    fn animate(a: &Self, b: &Self, p: f64, _: &Mix) -> Option<Self> {
        Some(crate::computed::CornerRadius {
            horizontal: mix_length(&a.horizontal, &b.horizontal, p),
            vertical: mix_length(&a.vertical, &b.vertical, p),
        })
    }
}

impl Animate for BackgroundPosition {
    fn animate(a: &Self, b: &Self, p: f64, _: &Mix) -> Option<Self> {
        Some(BackgroundPosition {
            x: mix_length(&a.x, &b.x, p),
            y: mix_length(&a.y, &b.y, p),
        })
    }
}

impl Animate for TransformOrigin {
    fn animate(a: &Self, b: &Self, p: f64, _: &Mix) -> Option<Self> {
        Some(TransformOrigin {
            x: mix_length(&a.x, &b.x, p),
            y: mix_length(&a.y, &b.y, p),
        })
    }
}

impl Animate for BackgroundSize {
    fn animate(a: &Self, b: &Self, p: f64, mix: &Mix) -> Option<Self> {
        match (a, b) {
            (BackgroundSize::Size(w1, h1), BackgroundSize::Size(w2, h2)) => {
                let side = |x: &LengthPercentageAuto, y: &LengthPercentageAuto| match (x, y) {
                    (LengthPercentageAuto::Auto, LengthPercentageAuto::Auto) => {
                        Some(LengthPercentageAuto::Auto)
                    }
                    _ => LengthPercentageAuto::animate(x, y, p, mix),
                };
                Some(BackgroundSize::Size(side(w1, w2)?, side(h1, h2)?))
            }
            _ => None,
        }
    }
}

impl Animate for AspectRatio {
    fn animate(a: &Self, b: &Self, p: f64, _: &Mix) -> Option<Self> {
        // CSS Sizing 4 section 5.1: ratios interpolate by their logarithm;
        // `auto` and a missing ratio animate discretely.
        match (a.ratio, b.ratio) {
            (Some(x), Some(y)) if a.auto == b.auto && x > 0.0 && y > 0.0 => {
                let value = lerp(f64::from(x).ln(), f64::from(y).ln(), p).exp() as f32;
                Some(AspectRatio {
                    auto: a.auto,
                    ratio: Some(clean(value).max(f32::MIN_POSITIVE)),
                })
            }
            _ => None,
        }
    }
}

impl Animate for Clip {
    fn animate(a: &Self, b: &Self, p: f64, _: &Mix) -> Option<Self> {
        let (Clip::Rect(x), Clip::Rect(y)) = (a, b) else {
            return None;
        };
        let side = |u: Option<f32>, v: Option<f32>| match (u, v) {
            (Some(u), Some(v)) => Some(Some(lerp32(u, v, p))),
            (None, None) => Some(None),
            _ => None,
        };
        Some(Clip::Rect(Box::new(ClipRect {
            top: side(x.top, y.top)?,
            right: side(x.right, y.right)?,
            bottom: side(x.bottom, y.bottom)?,
            left: side(x.left, y.left)?,
        })))
    }
}

// ----- shadows -----

/// CSS Backgrounds 3 section 7.2: the shorter list is padded with
/// transparent shadows of zero size; a pair of which one is `inset` and
/// the other not makes the lists discrete.
impl Animate for BoxShadowList {
    fn animate(a: &Self, b: &Self, p: f64, mix: &Mix) -> Option<Self> {
        let length = a.len().max(b.len());
        let mut out = Vec::with_capacity(length);
        for index in 0..length {
            let pad = |other: &BoxShadow| BoxShadow {
                offset_x: 0.0,
                offset_y: 0.0,
                blur: 0.0,
                spread: 0.0,
                color: Color::TRANSPARENT,
                inset: other.inset,
            };
            let (x, y) = match (a.get(index), b.get(index)) {
                (Some(x), Some(y)) => (*x, *y),
                (Some(x), None) => (*x, pad(x)),
                (None, Some(y)) => (pad(y), *y),
                (None, None) => break,
            };
            if x.inset != y.inset {
                return None;
            }
            out.push(BoxShadow {
                offset_x: lerp32(x.offset_x, y.offset_x, p),
                offset_y: lerp32(x.offset_y, y.offset_y, p),
                blur: lerp32(x.blur, y.blur, p).max(0.0),
                spread: lerp32(x.spread, y.spread, p),
                color: Color::animate(&x.color, &y.color, p, mix)?,
                inset: x.inset,
            });
        }
        Some(BoxShadowList::new(out))
    }
}

// ----- transforms -----

/// A 2D affine matrix `[a, b, c, d, e, f]`: x' = a x + c y + e,
/// y' = b x + d y + f.
type Matrix = [f64; 6];

const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

fn multiply(m: &Matrix, n: &Matrix) -> Matrix {
    [
        m[0] * n[0] + m[2] * n[1],
        m[1] * n[0] + m[3] * n[1],
        m[0] * n[2] + m[2] * n[3],
        m[1] * n[2] + m[3] * n[3],
        m[0] * n[4] + m[2] * n[5] + m[4],
        m[1] * n[4] + m[3] * n[5] + m[5],
    ]
}

/// The matrix of one function; `None` for a translation by a percentage,
/// which needs the box's size.
fn matrix_of(op: &TransformOp) -> Option<Matrix> {
    Some(match op {
        TransformOp::Translate(x, y) => [
            1.0,
            0.0,
            0.0,
            1.0,
            f64::from(x.as_px()?),
            f64::from(y.as_px()?),
        ],
        TransformOp::Scale(sx, sy) => [f64::from(*sx), 0.0, 0.0, f64::from(*sy), 0.0, 0.0],
        TransformOp::Rotate(angle) => {
            let (sin, cos) = f64::from(*angle).sin_cos();
            [cos, sin, -sin, cos, 0.0, 0.0]
        }
        TransformOp::Skew(ax, ay) => [
            1.0,
            f64::from(*ay).tan(),
            f64::from(*ax).tan(),
            1.0,
            0.0,
            0.0,
        ],
        TransformOp::Matrix(m) => m.map(f64::from),
    })
}

fn matrix_of_list(ops: &[TransformOp]) -> Option<Matrix> {
    let mut matrix = IDENTITY;
    for op in ops {
        matrix = multiply(&matrix, &matrix_of(op)?);
    }
    Some(matrix)
}

/// A matrix taken apart (CSS Transforms 1 section 9.2 / the 2D
/// "unmatrix"): translation, scale, rotation and what is left (a shear).
#[derive(Clone, Copy, Debug)]
struct Decomposed {
    translate: [f64; 2],
    scale: [f64; 2],
    angle: f64,
    /// The remaining 2x2 matrix, columns (m11, m12) and (m21, m22).
    m: [f64; 4],
}

fn decompose(matrix: &Matrix) -> Option<Decomposed> {
    let [a, b, c, d, e, f] = *matrix;
    let mut row0 = [a, b];
    let mut row1 = [c, d];
    let mut scale = [a.hypot(b), c.hypot(d)];
    let determinant = a * d - b * c;
    if determinant == 0.0 && scale[0] == 0.0 && scale[1] == 0.0 {
        return None;
    }
    if determinant < 0.0 {
        if row0[0] < row1[1] {
            scale[0] = -scale[0];
        } else {
            scale[1] = -scale[1];
        }
    }
    if scale[0] != 0.0 {
        row0 = [row0[0] / scale[0], row0[1] / scale[0]];
    }
    if scale[1] != 0.0 {
        row1 = [row1[0] / scale[1], row1[1] / scale[1]];
    }
    let angle = row0[1].atan2(row0[0]);
    if angle != 0.0 {
        // Undo the rotation: R(-angle) applied to both columns.
        let (sn, cs) = (-row0[1], row0[0]);
        let (m11, m12, m21, m22) = (row0[0], row0[1], row1[0], row1[1]);
        row0 = [cs * m11 - sn * m12, sn * m11 + cs * m12];
        row1 = [cs * m21 - sn * m22, sn * m21 + cs * m22];
    }
    Some(Decomposed {
        translate: [e, f],
        scale,
        angle,
        m: [row0[0], row0[1], row1[0], row1[1]],
    })
}

fn recompose(parts: &Decomposed) -> Matrix {
    // M = T · R(angle) · K · S, the inverse of `decompose`.
    let (sin, cos) = parts.angle.sin_cos();
    let rotation = [cos, sin, -sin, cos, 0.0, 0.0];
    let shear = [parts.m[0], parts.m[1], parts.m[2], parts.m[3], 0.0, 0.0];
    let scale = [parts.scale[0], 0.0, 0.0, parts.scale[1], 0.0, 0.0];
    let mut matrix = multiply(&multiply(&rotation, &shear), &scale);
    matrix[4] = parts.translate[0];
    matrix[5] = parts.translate[1];
    matrix
}

fn mix_matrices(from: &Matrix, to: &Matrix, p: f64) -> Option<Matrix> {
    let mut a = decompose(from)?;
    let mut b = decompose(to)?;
    use std::f64::consts::PI;
    // One end flipped in x and the other in y: an unflipped rotation.
    if (a.scale[0] < 0.0 && b.scale[1] < 0.0) || (a.scale[1] < 0.0 && b.scale[0] < 0.0) {
        a.scale = [-a.scale[0], -a.scale[1]];
        a.angle += if a.angle < 0.0 { PI } else { -PI };
    }
    // Do not rotate the long way around.
    if a.angle == 0.0 {
        a.angle = 2.0 * PI;
    }
    if b.angle == 0.0 {
        b.angle = 2.0 * PI;
    }
    if (a.angle - b.angle).abs() > PI {
        if a.angle > b.angle {
            a.angle -= 2.0 * PI;
        } else {
            b.angle -= 2.0 * PI;
        }
    }
    let mixed = Decomposed {
        translate: [
            lerp(a.translate[0], b.translate[0], p),
            lerp(a.translate[1], b.translate[1], p),
        ],
        scale: [
            lerp(a.scale[0], b.scale[0], p),
            lerp(a.scale[1], b.scale[1], p),
        ],
        angle: lerp(a.angle, b.angle, p),
        m: [
            lerp(a.m[0], b.m[0], p),
            lerp(a.m[1], b.m[1], p),
            lerp(a.m[2], b.m[2], p),
            lerp(a.m[3], b.m[3], p),
        ],
    };
    Some(recompose(&mixed))
}

fn to_op(matrix: &Matrix) -> TransformOp {
    TransformOp::Matrix(matrix.map(|value| clean(value as f32)))
}

/// The identity function of the same kind (CSS Transforms 1 section 9.3).
fn identity_like(op: &TransformOp) -> TransformOp {
    match op {
        TransformOp::Translate(..) => {
            TransformOp::Translate(LengthPercentage::ZERO, LengthPercentage::ZERO)
        }
        TransformOp::Scale(..) => TransformOp::Scale(1.0, 1.0),
        TransformOp::Rotate(_) => TransformOp::Rotate(0.0),
        TransformOp::Skew(..) => TransformOp::Skew(0.0, 0.0),
        TransformOp::Matrix(_) => TransformOp::Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]),
    }
}

/// Two functions of the same kind, interpolated argument by argument.
fn mix_pair(a: &TransformOp, b: &TransformOp, p: f64) -> Option<TransformOp> {
    Some(match (a, b) {
        (TransformOp::Translate(x1, y1), TransformOp::Translate(x2, y2)) => {
            TransformOp::Translate(mix_length(x1, x2, p), mix_length(y1, y2, p))
        }
        (TransformOp::Scale(x1, y1), TransformOp::Scale(x2, y2)) => {
            TransformOp::Scale(lerp32(*x1, *x2, p), lerp32(*y1, *y2, p))
        }
        (TransformOp::Rotate(a1), TransformOp::Rotate(a2)) => {
            TransformOp::Rotate(lerp32(*a1, *a2, p))
        }
        (TransformOp::Skew(x1, y1), TransformOp::Skew(x2, y2)) => {
            TransformOp::Skew(lerp32(*x1, *x2, p), lerp32(*y1, *y2, p))
        }
        (TransformOp::Matrix(m1), TransformOp::Matrix(m2)) => {
            to_op(&mix_matrices(&m1.map(f64::from), &m2.map(f64::from), p)?)
        }
        _ => return None,
    })
}

fn same_kind(a: &TransformOp, b: &TransformOp) -> bool {
    std::mem::discriminant(a) == std::mem::discriminant(b)
}

/// CSS Transforms 1 section 9 with the common-prefix rule of CSS
/// Transforms 2 section 15: functions of the same kind pair up from the
/// start; whatever is left becomes one matrix on each side.
impl Animate for TransformList {
    fn animate(a: &Self, b: &Self, p: f64, _: &Mix) -> Option<Self> {
        let (x, y) = (a.as_slice(), b.as_slice());
        if x.is_empty() && y.is_empty() {
            return Some(TransformList::NONE);
        }
        let padded: Vec<TransformOp>;
        let (x, y) = if x.is_empty() {
            padded = y.iter().map(identity_like).collect();
            (&padded[..], y)
        } else if y.is_empty() {
            padded = x.iter().map(identity_like).collect();
            (x, &padded[..])
        } else {
            (x, y)
        };
        let common = x.iter().zip(y).take_while(|(u, v)| same_kind(u, v)).count();
        let mut out = Vec::with_capacity(common + 1);
        for (u, v) in x.iter().zip(y).take(common) {
            out.push(mix_pair(u, v, p)?);
        }
        if common < x.len() || common < y.len() {
            let from = matrix_of_list(&x[common..])?;
            let to = matrix_of_list(&y[common..])?;
            out.push(to_op(&mix_matrices(&from, &to, p)?));
        }
        Some(TransformList::new(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at<T: Animate>(a: &T, b: &T, p: f64) -> Option<T> {
        T::animate(a, b, p, &Mix::NONE)
    }

    #[test]
    fn numbers_and_integers() {
        assert_eq!(at(&0.0f32, &10.0, 0.25), Some(2.5));
        assert_eq!(at(&1i32, &4, 0.5), Some(3));
        assert_eq!(at(&100u16, &900, 0.5), Some(500));
        // An easing that overshoots goes past the ends.
        assert_eq!(at(&0.0f32, &10.0, 1.5), Some(15.0));
    }

    #[test]
    fn lengths_and_percentages_mix_into_calc() {
        let px = LengthPercentage::Px(10.0);
        let percent = LengthPercentage::Percent(50.0);
        assert_eq!(
            at(&px, &LengthPercentage::Px(20.0), 0.5),
            Some(LengthPercentage::Px(15.0))
        );
        let mixed = at(&px, &percent, 0.5).unwrap();
        // calc(5px + 25%) against a basis of 100: 30.
        assert_eq!(mixed.resolve(100.0), 30.0);
        assert!(
            at(
                &LengthPercentageAuto::Auto,
                &LengthPercentageAuto::Px(1.0),
                0.5
            )
            .is_none()
        );
        assert_eq!(
            at(&Size::Px(0.0), &Size::Px(100.0), 0.3),
            Some(Size::Px(30.0))
        );
        assert!(at(&Size::Auto, &Size::Px(100.0), 0.3).is_none());
    }

    #[test]
    fn colours_mix_premultiplied() {
        let red = Rgba::rgb(255, 0, 0);
        let transparent = Rgba::TRANSPARENT;
        // Premultiplied: half way to transparent stays red, half alpha.
        assert_eq!(at(&red, &transparent, 0.5), Some(Rgba::new(255, 0, 0, 128)));
        let blue = Rgba::rgb(0, 0, 255);
        assert_eq!(at(&red, &blue, 0.5), Some(Rgba::rgb(128, 0, 128)));
        let mix = Mix {
            from_color: red,
            to_color: red,
        };
        assert_eq!(
            Color::animate(&Color::CurrentColor, &Color::Rgba(blue), 0.5, &mix),
            Some(Color::Rgba(Rgba::rgb(128, 0, 128)))
        );
        assert_eq!(
            Color::animate(&Color::CurrentColor, &Color::CurrentColor, 0.5, &mix),
            Some(Color::CurrentColor)
        );
    }

    #[test]
    fn visibility_is_visible_between() {
        let (v, h) = (Visibility::Visible, Visibility::Hidden);
        assert_eq!(at(&h, &v, 0.0), Some(h));
        assert_eq!(at(&h, &v, 0.01), Some(v));
        assert_eq!(at(&v, &h, 0.99), Some(v));
        assert_eq!(at(&v, &h, 1.0), Some(h));
        assert!(at(&h, &Visibility::Collapse, 0.5).is_none());
    }

    #[test]
    fn shadows_pad_and_refuse_inset_mismatch() {
        let shadow = BoxShadow {
            offset_x: 10.0,
            offset_y: 10.0,
            blur: 4.0,
            spread: 0.0,
            color: Color::Rgba(Rgba::BLACK),
            inset: false,
        };
        let none = BoxShadowList::NONE;
        let one = BoxShadowList::new(vec![shadow]);
        let half = at(&none, &one, 0.5).unwrap();
        assert_eq!(half[0].offset_x, 5.0);
        assert_eq!(half[0].blur, 2.0);
        assert_eq!(half[0].color, Color::Rgba(Rgba::new(0, 0, 0, 128)));
        let inset = BoxShadowList::new(vec![BoxShadow {
            inset: true,
            ..shadow
        }]);
        assert!(at(&one, &inset, 0.5).is_none());
    }

    #[test]
    fn transforms_pair_up_or_use_matrices() {
        let rotate = |deg: f32| TransformOp::Rotate(deg.to_radians());
        let a = TransformList::new(vec![rotate(0.0)]);
        let b = TransformList::new(vec![rotate(360.0)]);
        // Same functions: argument by argument, so a whole turn.
        let half = at(&a, &b, 0.5).unwrap();
        assert!(
            matches!(half[0], TransformOp::Rotate(r) if (r - std::f32::consts::PI).abs() < 1e-5)
        );
        // From none: identity functions of the other list's kinds.
        let translate = TransformList::new(vec![TransformOp::Translate(
            LengthPercentage::Px(100.0),
            LengthPercentage::Px(0.0),
        )]);
        let half = at(&TransformList::NONE, &translate, 0.5).unwrap();
        assert_eq!(
            half[0],
            TransformOp::Translate(LengthPercentage::Px(50.0), LengthPercentage::Px(0.0))
        );
        // Different kinds: through matrices. translate(100px) to scale(2)
        // at one half is a matrix with scale 1.5 and offset 50.
        let scale = TransformList::new(vec![TransformOp::Scale(2.0, 2.0)]);
        let half = at(&translate, &scale, 0.5).unwrap();
        let TransformOp::Matrix(m) = half[0] else {
            panic!("expected a matrix, got {half:?}");
        };
        let expected = [1.5f32, 0.0, 0.0, 1.5, 50.0, 0.0];
        for (got, want) in m.iter().zip(expected) {
            assert!((got - want).abs() < 1e-4, "{m:?}");
        }
    }

    #[test]
    fn matrices_round_trip_through_decomposition() {
        let samples: [Matrix; 4] = [
            [1.0, 0.0, 0.0, 1.0, 5.0, 7.0],
            [0.0, 1.0, -1.0, 0.0, 0.0, 0.0],
            [2.0, 0.5, 0.3, 1.5, -4.0, 9.0],
            [-1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        ];
        for matrix in samples {
            let back = recompose(&decompose(&matrix).unwrap());
            for (got, want) in back.iter().zip(matrix) {
                assert!(
                    (got - want).abs() < 1e-9,
                    "{matrix:?} came back as {back:?}"
                );
            }
            let same = mix_matrices(&matrix, &matrix, 0.5).unwrap();
            for (got, want) in same.iter().zip(matrix) {
                assert!(
                    (got - want).abs() < 1e-9,
                    "{matrix:?} mixed with itself: {same:?}"
                );
            }
        }
    }
}
