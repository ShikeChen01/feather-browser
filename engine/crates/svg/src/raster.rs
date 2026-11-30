//! Anti-aliased scanline rasterizer, stroke expansion, Porter-Duff compositing,
//! offscreen opacity layers, and `<clipPath>` alpha masking.

use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2, PI, TAU};

use crate::paint::{
    ComputedStyle, Display, FillRule, GradientSampler, LineCap, LineJoin, Paint, PaintFallback,
    Rgba, Units, Visibility,
};
use crate::path::{BBox, Path, Point, Subpath};
use crate::transform::Transform;
use crate::{ShapeKind, SvgDocument, SvgError, SvgNodeKind, compute_viewbox_transform};

/// Maximum pixels allowed for a single `render_rgba` call (64M pixels = 256 MiB RGBA).
pub const MAX_RENDER_PIXELS: usize = 64 * 1024 * 1024;

/// Number of vertical sub-scanlines per pixel row (power of two so `8 * 0.125 == 1.0` exactly).
const SUBSAMPLES: usize = 8;
const SUBSAMPLE_WEIGHT: f32 = 1.0 / (SUBSAMPLES as f32);

/// Hard caps to guarantee bounded runtime and memory on hostile SVGs.
const MAX_DASH_SEGMENTS: usize = 65_536;
const MAX_STROKE_RINGS: usize = 131_072;
const MAX_USE_DEPTH: usize = 32;
const MAX_RENDER_NODES: usize = 100_000;
const MAX_LAYER_DEPTH: usize = 16;
const MAX_CLIP_DEPTH: usize = 16;

/// Premultiplied RGBA8 framebuffer.
struct Canvas {
    width: u32,
    height: u32,
    /// Premultiplied RGBA8 bytes (`width * height * 4`).
    data: Vec<u8>,
}

impl Canvas {
    fn try_new(width: u32, height: u32) -> Result<Self, SvgError> {
        if width == 0 || height == 0 {
            return Err(SvgError::InvalidDimensions);
        }
        let pixels = u64::from(width) * u64::from(height);
        if pixels > MAX_RENDER_PIXELS as u64 {
            return Err(SvgError::TooLarge);
        }
        let byte_len = (pixels as usize)
            .checked_mul(4)
            .ok_or(SvgError::TooLarge)?;
        let mut data = Vec::new();
        data.try_reserve_exact(byte_len)
            .map_err(|_| SvgError::OutOfMemory)?;
        data.resize(byte_len, 0);
        Ok(Self {
            width,
            height,
            data,
        })
    }

    /// Converts premultiplied RGBA8 in place to straight-alpha RGBA8.
    fn into_straight_rgba(mut self) -> Vec<u8> {
        for px in self.data.chunks_exact_mut(4) {
            let a = px[3];
            if a == 0 {
                px[0] = 0;
                px[1] = 0;
                px[2] = 0;
            } else if a < 255 {
                let a32 = u32::from(a);
                let half = a32 / 2;
                px[0] = ((u32::from(px[0]) * 255 + half) / a32).min(255) as u8;
                px[1] = ((u32::from(px[1]) * 255 + half) / a32).min(255) as u8;
                px[2] = ((u32::from(px[2]) * 255 + half) / a32).min(255) as u8;
            }
        }
        self.data
    }

    /// Composites a premultiplied `layer` onto `self` with `opacity` and optional `clip_mask`.
    fn composite_layer(&mut self, layer: &Canvas, opacity: f64, clip_mask: Option<&[u8]>) {
        let op = opacity.clamp(0.0, 1.0) as f32;
        if op <= 0.0 {
            return;
        }
        let pixel_count = (self.width as usize) * (self.height as usize);
        for idx in 0..pixel_count {
            let off = idx * 4;
            let la = layer.data[off + 3];
            if la == 0 {
                continue;
            }
            let mask_factor = match clip_mask {
                Some(m) => {
                    let mv = m[idx];
                    if mv == 0 {
                        continue;
                    }
                    f32::from(mv) * (1.0 / 255.0)
                }
                None => 1.0,
            };
            let factor = op * mask_factor;
            let sp_r = f32::from(layer.data[off]) * (1.0 / 255.0) * factor;
            let sp_g = f32::from(layer.data[off + 1]) * (1.0 / 255.0) * factor;
            let sp_b = f32::from(layer.data[off + 2]) * (1.0 / 255.0) * factor;
            let sp_a = f32::from(la) * (1.0 / 255.0) * factor;
            blend_premul_pixel(&mut self.data[off..off + 4], sp_r, sp_g, sp_b, sp_a);
        }
    }
}

/// Composites a premultiplied source pixel `(sp_r, sp_g, sp_b, sp_a)` (`0.0..=1.0`)
/// over a premultiplied RGBA8 destination pixel using Porter-Duff `source-over`.
#[inline]
fn blend_premul_pixel(dst: &mut [u8], sp_r: f32, sp_g: f32, sp_b: f32, sp_a: f32) {
    if sp_a <= 0.0 {
        return;
    }
    if sp_a >= 1.0 - 1e-6 {
        dst[0] = (sp_r * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        dst[1] = (sp_g * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        dst[2] = (sp_b * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        dst[3] = 255;
        return;
    }
    let inv = 1.0 - sp_a;
    let dr = f32::from(dst[0]) * (1.0 / 255.0);
    let dg = f32::from(dst[1]) * (1.0 / 255.0);
    let db = f32::from(dst[2]) * (1.0 / 255.0);
    let da = f32::from(dst[3]) * (1.0 / 255.0);

    let out_r = sp_r + dr * inv;
    let out_g = sp_g + dg * inv;
    let out_b = sp_b + db * inv;
    let out_a = sp_a + da * inv;

    dst[0] = (out_r * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
    dst[1] = (out_g * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
    dst[2] = (out_b * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
    dst[3] = (out_a * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
}

/// Blends straight-alpha color `src` with coverage `cov` (`0.0..=1.0`) onto `dst`.
#[inline]
fn blend_straight_pixel(dst: &mut [u8], src: Rgba, cov: f32) {
    if src.a == 0 || cov <= 0.0 {
        return;
    }
    if src.a == 255 && cov >= 1.0 - 1e-6 {
        dst[0] = src.r;
        dst[1] = src.g;
        dst[2] = src.b;
        dst[3] = 255;
        return;
    }
    let alpha = (f32::from(src.a) * (1.0 / 255.0) * cov).clamp(0.0, 1.0);
    let sp_r = f32::from(src.r) * (1.0 / 255.0) * alpha;
    let sp_g = f32::from(src.g) * (1.0 / 255.0) * alpha;
    let sp_b = f32::from(src.b) * (1.0 / 255.0) * alpha;
    blend_premul_pixel(dst, sp_r, sp_g, sp_b, alpha);
}

/// Allocates a zeroed alpha mask of `width * height` bytes safely.
fn try_alloc_mask(width: u32, height: u32) -> Result<Vec<u8>, SvgError> {
    let len = (width as usize)
        .checked_mul(height as usize)
        .ok_or(SvgError::TooLarge)?;
    if len > MAX_RENDER_PIXELS {
        return Err(SvgError::TooLarge);
    }
    let mut mask = Vec::new();
    mask.try_reserve_exact(len)
        .map_err(|_| SvgError::OutOfMemory)?;
    mask.resize(len, 0);
    Ok(mask)
}

/// Renders `doc` into a straight-alpha RGBA buffer of size `width * height * 4`.
pub(crate) fn render_document(
    doc: &SvgDocument,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, SvgError> {
    let root_canvas = Canvas::try_new(width, height)?;
    let mut row_cov = Vec::new();
    row_cov
        .try_reserve_exact(width as usize)
        .map_err(|_| SvgError::OutOfMemory)?;
    row_cov.resize(width as usize, 0.0f32);

    if doc.nodes.is_empty() {
        return Ok(root_canvas.into_straight_rgba());
    }

    // Compute root viewport -> device transform.
    let target_w = f64::from(width);
    let target_h = f64::from(height);
    let (root_ctm, root_viewport) = match doc.root_view_box {
        Some(vb) => {
            if vb.width <= 0.0 || vb.height <= 0.0 {
                return Ok(root_canvas.into_straight_rgba());
            }
            let tf = compute_viewbox_transform(vb, target_w, target_h, doc.root_preserve_aspect_ratio);
            (tf, (vb.width, vb.height))
        }
        None => {
            let iw = doc.intrinsic_width;
            let ih = doc.intrinsic_height;
            if iw <= 0.0 || ih <= 0.0 {
                return Ok(root_canvas.into_straight_rgba());
            }
            (Transform::scale(target_w / iw, target_h / ih), (iw, ih))
        }
    };

    let mut state = RenderState {
        doc,
        width,
        height,
        canvases: vec![root_canvas],
        // Each layer scope maintains its own clip stack so group clip-paths apply once
        // on layer composite rather than double-attenuating anti-aliased edges.
        clip_scopes: vec![Vec::new()],
        frames: vec![Frame {
            ctm: root_ctm,
            style: ComputedStyle::default(),
            viewport: root_viewport,
            fallback_opacity: 1.0,
        }],
        use_stack: Vec::new(),
        row_cov,
        visited_nodes: 0,
        scratch_children: Vec::new(),
    };

    state.run_root()?;

    let final_canvas = state
        .canvases
        .pop()
        .unwrap_or_else(|| Canvas {
            width,
            height,
            data: Vec::new(),
        });
    Ok(final_canvas.into_straight_rgba())
}

struct Frame {
    ctm: Transform,
    style: ComputedStyle,
    viewport: (f64, f64),
    fallback_opacity: f64,
}

enum RenderOp {
    EnterNode {
        node_idx: u32,
        /// Allow rendering `<symbol>` when explicitly invoked by `<use>`.
        from_use: bool,
        /// Optional override size from `<use width="..." height="..."/>` for `<symbol>`.
        use_size: Option<(Option<f64>, Option<f64>)>,
    },
    PopFrame,
    PopOpacityLayer {
        opacity: f64,
    },
    PopClipMask,
    PopUseStack,
}

struct RenderState<'a> {
    doc: &'a SvgDocument,
    width: u32,
    height: u32,
    canvases: Vec<Canvas>,
    clip_scopes: Vec<Vec<Vec<u8>>>,
    frames: Vec<Frame>,
    use_stack: Vec<u32>,
    row_cov: Vec<f32>,
    visited_nodes: usize,
    scratch_children: Vec<u32>,
}

impl<'a> RenderState<'a> {
    #[inline]
    fn current_clip(&self) -> Option<&[u8]> {
        self.clip_scopes
            .last()
            .and_then(|s| s.last())
            .map(Vec::as_slice)
    }

    fn run_root(&mut self) -> Result<(), SvgError> {
        let mut ops: Vec<RenderOp> = Vec::with_capacity(64);
        ops.push(RenderOp::EnterNode {
            node_idx: 0,
            from_use: false,
            use_size: None,
        });

        while let Some(op) = ops.pop() {
            match op {
                RenderOp::PopFrame => {
                    self.frames.pop();
                }
                RenderOp::PopUseStack => {
                    self.use_stack.pop();
                }
                RenderOp::PopClipMask => {
                    if let Some(scope) = self.clip_scopes.last_mut() {
                        scope.pop();
                    }
                }
                RenderOp::PopOpacityLayer { opacity } => {
                    self.clip_scopes.pop();
                    if self.canvases.len() >= 2
                        && let Some(layer) = self.canvases.pop()
                    {
                        let clip = self
                            .clip_scopes
                            .last()
                            .and_then(|s| s.last())
                            .map(Vec::as_slice);
                        let parent_idx = self.canvases.len() - 1;
                        let parent = &mut self.canvases[parent_idx];
                        parent.composite_layer(&layer, opacity, clip);
                    }
                }
                RenderOp::EnterNode {
                    node_idx,
                    from_use,
                    use_size,
                } => {
                    self.visited_nodes += 1;
                    if self.visited_nodes > MAX_RENDER_NODES {
                        break;
                    }
                    let Some(node) = self.doc.nodes.get(node_idx as usize) else {
                        continue;
                    };

                    // Skip non-rendered containers unless invoked via `<use>`.
                    match &node.kind {
                        SvgNodeKind::Defs | SvgNodeKind::ClipPath { .. } => continue,
                        SvgNodeKind::Viewport {
                            is_symbol: true, ..
                        } if !from_use => continue,
                        _ => {}
                    }

                    let Some(parent_frame) = self.frames.last() else {
                        continue;
                    };
                    let ctm = parent_frame.ctm;
                    let viewport = parent_frame.viewport;
                    let fallback_opacity = parent_frame.fallback_opacity;

                    let local_style = self.doc.style_of(node.style_idx);
                    let style = parent_frame.style.inherit_and_apply(local_style);
                    if style.display == Display::None {
                        continue;
                    }

                    // For root `<svg>`, its transform attribute (if any) applies in addition to root_ctm.
                    let local_tf = local_style.css_transform.unwrap_or(node.transform);
                    let node_ctm = ctm.multiply(local_tf);
                    if !node_ctm.is_finite() {
                        continue;
                    }

                    // Shapes are handled directly as leaf drawing ops.
                    if let SvgNodeKind::Shape(ref shape_kind) = node.kind {
                        if style.visibility == Visibility::Hidden {
                            continue;
                        }
                        self.render_shape(
                            shape_kind,
                            node_ctm,
                            &style,
                            viewport,
                            fallback_opacity,
                        )?;
                        continue;
                    }

                    // Container / `<use>` / nested `<svg>` / `<symbol>`.
                    let eff_opacity = (style.opacity * fallback_opacity).clamp(0.0, 1.0);
                    if eff_opacity <= 0.0 {
                        continue;
                    }

                    let mut pushed_clip = false;
                    if let Some(ref clip_id) = style.clip_path
                        && let Some(scope) = self.clip_scopes.last()
                        && scope.len() < MAX_CLIP_DEPTH
                    {
                        let doc_ref = self.doc;
                        if let Some(mask) = self.build_clip_mask(
                            clip_id,
                            node_ctm,
                            viewport,
                            || compute_subtree_bbox(doc_ref, node_idx, viewport),
                        )? && let Some(scope) = self.clip_scopes.last_mut()
                        {
                            scope.push(mask);
                            pushed_clip = true;
                        }
                    }
                    if pushed_clip {
                        ops.push(RenderOp::PopClipMask);
                    }

                    // Allocate offscreen opacity layer only when `style.opacity < 1.0`.
                    let mut child_fallback_opacity = fallback_opacity;
                    if style.opacity < 1.0 - 1e-6 {
                        if self.canvases.len() < MAX_LAYER_DEPTH {
                            if let Ok(layer) = Canvas::try_new(self.width, self.height) {
                                self.canvases.push(layer);
                                self.clip_scopes.push(Vec::new());
                                ops.push(RenderOp::PopOpacityLayer {
                                    opacity: style.opacity * fallback_opacity,
                                });
                                child_fallback_opacity = 1.0;
                            } else {
                                child_fallback_opacity = eff_opacity;
                            }
                        } else {
                            child_fallback_opacity = eff_opacity;
                        }
                    }

                    match &node.kind {
                        SvgNodeKind::Group => {
                            self.frames.push(Frame {
                                ctm: node_ctm,
                                style,
                                viewport,
                                fallback_opacity: child_fallback_opacity,
                            });
                            ops.push(RenderOp::PopFrame);
                            self.push_children_ops(node_idx, &mut ops);
                        }
                        SvgNodeKind::Viewport {
                            x,
                            y,
                            width: vw_attr,
                            height: vh_attr,
                            view_box,
                            preserve_aspect_ratio,
                            is_symbol,
                        } => {
                            let (child_ctm, child_viewport) = if node_idx == 0 && !from_use {
                                (node_ctm, viewport)
                            } else {
                                let ox = if *is_symbol {
                                    0.0
                                } else {
                                    x.resolve(viewport.0)
                                };
                                let oy = if *is_symbol {
                                    0.0
                                } else {
                                    y.resolve(viewport.1)
                                };
                                let (uw, uh) = use_size.unwrap_or((None, None));
                                let w = uw
                                    .or_else(|| vw_attr.map(|l| l.resolve(viewport.0)))
                                    .unwrap_or(viewport.0);
                                let h = uh
                                    .or_else(|| vh_attr.map(|l| l.resolve(viewport.1)))
                                    .unwrap_or(viewport.1);
                                let base = node_ctm.multiply(Transform::translate(ox, oy));
                                if let Some(vb) = view_box {
                                    if vb.width <= 0.0 || vb.height <= 0.0 || w <= 0.0 || h <= 0.0 {
                                        continue;
                                    }
                                    let vtf = compute_viewbox_transform(
                                        *vb,
                                        w,
                                        h,
                                        *preserve_aspect_ratio,
                                    );
                                    (base.multiply(vtf), (vb.width, vb.height))
                                } else {
                                    (base, (w.max(1.0), h.max(1.0)))
                                }
                            };
                            self.frames.push(Frame {
                                ctm: child_ctm,
                                style,
                                viewport: child_viewport,
                                fallback_opacity: child_fallback_opacity,
                            });
                            ops.push(RenderOp::PopFrame);
                            self.push_children_ops(node_idx, &mut ops);
                        }
                        SvgNodeKind::Use {
                            href,
                            x,
                            y,
                            width: uw,
                            height: uh,
                        } => {
                            let Some(&target_idx) = self.doc.id_map.get(href) else {
                                continue;
                            };
                            if self.use_stack.len() >= MAX_USE_DEPTH
                                || self.use_stack.contains(&target_idx)
                            {
                                continue;
                            }
                            let ux = x.resolve(viewport.0);
                            let uy = y.resolve(viewport.1);
                            let use_ctm = node_ctm.multiply(Transform::translate(ux, uy));
                            if !use_ctm.is_finite() {
                                continue;
                            }
                            let resolved_use_size = (
                                uw.map(|l| l.resolve(viewport.0)),
                                uh.map(|l| l.resolve(viewport.1)),
                            );
                            self.use_stack.push(target_idx);
                            ops.push(RenderOp::PopUseStack);
                            self.frames.push(Frame {
                                ctm: use_ctm,
                                style,
                                viewport,
                                fallback_opacity: child_fallback_opacity,
                            });
                            ops.push(RenderOp::PopFrame);
                            ops.push(RenderOp::EnterNode {
                                node_idx: target_idx,
                                from_use: true,
                                use_size: Some(resolved_use_size),
                            });
                        }
                        SvgNodeKind::Defs | SvgNodeKind::ClipPath { .. } | SvgNodeKind::Shape(_) => {
                        }
                    }
                }
            }
        }

        Ok(())
    }

    fn push_children_ops(&mut self, parent_idx: u32, ops: &mut Vec<RenderOp>) {
        self.scratch_children.clear();
        let mut child = self.doc.nodes[parent_idx as usize].first_child;
        while let Some(cid) = child {
            self.scratch_children.push(cid);
            child = self.doc.nodes.get(cid as usize).and_then(|n| n.next_sibling);
        }
        for &cid in self.scratch_children.iter().rev() {
            ops.push(RenderOp::EnterNode {
                node_idx: cid,
                from_use: false,
                use_size: None,
            });
        }
    }

    fn render_shape(
        &mut self,
        shape: &ShapeKind,
        ctm: Transform,
        style: &ComputedStyle,
        viewport: (f64, f64),
        fallback_opacity: f64,
    ) -> Result<(), SvgError> {
        let eff_opacity = (style.opacity * fallback_opacity).clamp(0.0, 1.0);
        if eff_opacity <= 0.0 {
            return Ok(());
        }
        let scale = ctm.max_scale();
        if !scale.is_finite() || scale < 1e-9 {
            return Ok(());
        }

        let has_fill = !matches!(style.fill, Paint::None) && style.fill_opacity > 0.0;
        let vdiag = (viewport.0 * viewport.0 + viewport.1 * viewport.1).sqrt() * FRAC_1_SQRT_2;
        let stroke_width = style.stroke_width.resolve(vdiag);
        let has_stroke =
            !matches!(style.stroke, Paint::None) && style.stroke_opacity > 0.0 && stroke_width > 0.0;

        if !has_fill && !has_stroke {
            return Ok(());
        }

        let path_owned: Option<Path>;
        let path: &Path = match shape {
            ShapeKind::Path(p) => p,
            _ => {
                path_owned = Some(shape.to_path(viewport));
                match path_owned.as_ref() {
                    Some(p) => p,
                    None => return Ok(()),
                }
            }
        };
        if path.is_empty() {
            return Ok(());
        }

        let tol = (0.25 / scale).clamp(1e-4, 10.0);
        let subpaths = path.flatten(tol);
        if subpaths.is_empty() {
            return Ok(());
        }
        let bbox = Subpath::bounds(&subpaths);

        // Apply element-local clip-path if present.
        let mut pushed_clip = false;
        if let Some(ref clip_id) = style.clip_path
            && let Some(scope) = self.clip_scopes.last()
            && scope.len() < MAX_CLIP_DEPTH
            && let Some(mask) = self.build_clip_mask(clip_id, ctm, viewport, || bbox)?
            && let Some(scope) = self.clip_scopes.last_mut()
        {
            scope.push(mask);
            pushed_clip = true;
        }

        // If shape has BOTH fill & stroke and opacity < 1.0, composite them together in an
        // offscreen layer so stroke doesn't reveal underlying fill through alpha blending.
        let use_layer = eff_opacity < 1.0 - 1e-6
            && has_fill
            && has_stroke
            && self.canvases.len() < MAX_LAYER_DEPTH;

        let mut pushed_layer = false;
        let paint_op_mult = if use_layer {
            if let Ok(layer) = Canvas::try_new(self.width, self.height) {
                self.canvases.push(layer);
                self.clip_scopes.push(Vec::new());
                pushed_layer = true;
                1.0
            } else {
                eff_opacity
            }
        } else {
            eff_opacity
        };

        if has_fill {
            let fill_op = (style.fill_opacity * paint_op_mult).clamp(0.0, 1.0);
            self.paint_subpaths(
                &subpaths,
                ctm,
                style.fill_rule,
                &style.fill,
                style.color,
                fill_op,
                bbox,
                viewport,
            );
        }

        if has_stroke {
            let stroke_op = (style.stroke_opacity * paint_op_mult).clamp(0.0, 1.0);
            let dash_px: Option<Vec<f64>> = style
                .stroke_dasharray
                .as_ref()
                .map(|list| list.iter().map(|l| l.resolve(vdiag)).collect());
            let dashoffset_px = style.stroke_dashoffset.resolve(vdiag);
            let stroke_rings = expand_stroke(
                &subpaths,
                stroke_width,
                style.stroke_linecap,
                style.stroke_linejoin,
                style.stroke_miterlimit,
                dash_px.as_deref(),
                dashoffset_px,
                tol,
            );
            if !stroke_rings.is_empty() {
                self.paint_subpaths(
                    &stroke_rings,
                    ctm,
                    FillRule::NonZero,
                    &style.stroke,
                    style.color,
                    stroke_op,
                    bbox,
                    viewport,
                );
            }
        }

        if pushed_layer {
            self.clip_scopes.pop();
            if self.canvases.len() >= 2
                && let Some(layer) = self.canvases.pop()
            {
                let clip = self
                    .clip_scopes
                    .last()
                    .and_then(|s| s.last())
                    .map(Vec::as_slice);
                let parent_idx = self.canvases.len() - 1;
                self.canvases[parent_idx].composite_layer(&layer, eff_opacity, clip);
            }
        }

        if pushed_clip && let Some(scope) = self.clip_scopes.last_mut() {
            scope.pop();
        }

        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_subpaths(
        &mut self,
        subpaths: &[Subpath],
        ctm: Transform,
        fill_rule: FillRule,
        paint: &Paint,
        current_color: Rgba,
        opacity: f64,
        bbox: Option<BBox>,
        viewport: (f64, f64),
    ) {
        if opacity <= 0.0 {
            return;
        }
        enum ResolvedPaint {
            Solid(Rgba),
            Grad(GradientSampler),
        }

        let resolved = match paint {
            Paint::None => return,
            Paint::Color(c) => ResolvedPaint::Solid(c.with_opacity(opacity)),
            Paint::CurrentColor => ResolvedPaint::Solid(current_color.with_opacity(opacity)),
            Paint::Url { id, fallback } => {
                if let Some(sampler) = GradientSampler::resolve(
                    id,
                    &self.doc.gradients,
                    ctm,
                    bbox,
                    viewport,
                    opacity,
                ) {
                    ResolvedPaint::Grad(sampler)
                } else {
                    match fallback {
                        Some(PaintFallback::Color(c)) => {
                            ResolvedPaint::Solid(c.with_opacity(opacity))
                        }
                        Some(PaintFallback::CurrentColor) => {
                            ResolvedPaint::Solid(current_color.with_opacity(opacity))
                        }
                        Some(PaintFallback::None) | None => return,
                    }
                }
            }
        };

        let width = self.width;
        let height = self.height;
        let canvas_idx = self.canvases.len().saturating_sub(1);

        // Borrow disjoint fields of `self` for rasterization.
        let canvas = &mut self.canvases[canvas_idx];
        let clip_mask = self
            .clip_scopes
            .last()
            .and_then(|s| s.last())
            .map(Vec::as_slice);
        let row_cov = &mut self.row_cov;

        match resolved {
            ResolvedPaint::Solid(color) => {
                if color.a == 0 {
                    return;
                }
                rasterize_subpaths(
                    subpaths,
                    ctm,
                    fill_rule,
                    width,
                    height,
                    row_cov,
                    |y, min_x, max_x, covs| {
                        let row_off = (y as usize) * (width as usize);
                        for x in (min_x as usize)..(max_x as usize) {
                            let mut cov = covs[x].clamp(0.0, 1.0);
                            if cov <= 0.0 {
                                continue;
                            }
                            if let Some(mask) = clip_mask {
                                let mv = mask[row_off + x];
                                if mv == 0 {
                                    continue;
                                }
                                cov *= f32::from(mv) * (1.0 / 255.0);
                            }
                            let off = (row_off + x) * 4;
                            blend_straight_pixel(&mut canvas.data[off..off + 4], color, cov);
                        }
                    },
                );
            }
            ResolvedPaint::Grad(sampler) => {
                rasterize_subpaths(
                    subpaths,
                    ctm,
                    fill_rule,
                    width,
                    height,
                    row_cov,
                    |y, min_x, max_x, covs| {
                        let row_off = (y as usize) * (width as usize);
                        let py = f64::from(y) + 0.5;
                        for x in (min_x as usize)..(max_x as usize) {
                            let mut cov = covs[x].clamp(0.0, 1.0);
                            if cov <= 0.0 {
                                continue;
                            }
                            if let Some(mask) = clip_mask {
                                let mv = mask[row_off + x];
                                if mv == 0 {
                                    continue;
                                }
                                cov *= f32::from(mv) * (1.0 / 255.0);
                            }
                            let color = sampler.sample((x as f64) + 0.5, py);
                            if color.a == 0 {
                                continue;
                            }
                            let off = (row_off + x) * 4;
                            blend_straight_pixel(&mut canvas.data[off..off + 4], color, cov);
                        }
                    },
                );
            }
        }
    }

    /// Computes a clip mask for `<clipPath id="clip_id">`, intersected with the
    /// current active clip mask in the top clip scope (if any).
    fn build_clip_mask<F>(
        &mut self,
        clip_id: &str,
        element_ctm: Transform,
        viewport: (f64, f64),
        bbox_fn: F,
    ) -> Result<Option<Vec<u8>>, SvgError>
    where
        F: FnOnce() -> Option<BBox>,
    {
        let Some(&clip_node_idx) = self.doc.id_map.get(clip_id) else {
            return Ok(None);
        };
        let Some(clip_node) = self.doc.nodes.get(clip_node_idx as usize) else {
            return Ok(None);
        };
        let SvgNodeKind::ClipPath { units } = clip_node.kind else {
            return Ok(None);
        };

        let mut mask = try_alloc_mask(self.width, self.height)?;
        let clip_local_tf = self
            .doc
            .style_of(clip_node.style_idx)
            .css_transform
            .unwrap_or(clip_node.transform);

        let base_ctm = match units {
            Units::UserSpaceOnUse => element_ctm.multiply(clip_local_tf),
            Units::ObjectBoundingBox => {
                let Some(b) = bbox_fn() else {
                    return Ok(Some(mask)); // empty bbox -> everything clipped out
                };
                let bw = b.width();
                let bh = b.height();
                if bw <= 1e-12 || bh <= 1e-12 {
                    return Ok(Some(mask));
                }
                let bbox_tf = Transform([bw, 0.0, 0.0, bh, b.min_x, b.min_y]);
                element_ctm.multiply(bbox_tf).multiply(clip_local_tf)
            }
        };

        if !base_ctm.is_finite() {
            return Ok(Some(mask));
        }

        // Iteratively collect and rasterize all clip shapes (including `<use>` inside `<clipPath>`).
        let mut stack: Vec<(u32, Transform, FillRule, usize)> = Vec::new();
        let mut child = clip_node.first_child;
        let clip_rule_root = self
            .doc
            .style_of(clip_node.style_idx)
            .clip_rule
            .unwrap_or(FillRule::NonZero);
        let mut init_children = Vec::new();
        while let Some(cid) = child {
            init_children.push(cid);
            child = self.doc.nodes.get(cid as usize).and_then(|n| n.next_sibling);
        }
        for &cid in init_children.iter().rev() {
            stack.push((cid, base_ctm, clip_rule_root, 0));
        }

        let width = self.width;
        let height = self.height;
        let mut clip_visits = 0usize;

        while let Some((nid, ctm, inherited_rule, use_depth)) = stack.pop() {
            clip_visits += 1;
            if clip_visits > 4096 {
                break;
            }
            let Some(n) = self.doc.nodes.get(nid as usize) else {
                continue;
            };
            let ls = self.doc.style_of(n.style_idx);
            if ls.display == Some(Display::None) {
                continue;
            }
            let rule = ls.clip_rule.unwrap_or(inherited_rule);
            let tf = ls.css_transform.unwrap_or(n.transform);
            let cur_ctm = ctm.multiply(tf);
            if !cur_ctm.is_finite() {
                continue;
            }
            match &n.kind {
                SvgNodeKind::Shape(shape) => {
                    if ls.visibility == Some(Visibility::Hidden) {
                        continue;
                    }
                    let scale = cur_ctm.max_scale();
                    if !scale.is_finite() || scale < 1e-9 {
                        continue;
                    }
                    let path_owned: Option<Path>;
                    let path: &Path = match shape {
                        ShapeKind::Path(p) => p,
                        _ => {
                            path_owned = Some(shape.to_path(viewport));
                            match path_owned.as_ref() {
                                Some(p) => p,
                                None => continue,
                            }
                        }
                    };
                    if path.is_empty() {
                        continue;
                    }
                    let tol = (0.25 / scale).clamp(1e-4, 10.0);
                    let subpaths = path.flatten(tol);
                    if subpaths.is_empty() {
                        continue;
                    }
                    rasterize_subpaths(
                        &subpaths,
                        cur_ctm,
                        rule,
                        width,
                        height,
                        &mut self.row_cov,
                        |y, min_x, max_x, covs| {
                            let row_off = (y as usize) * (width as usize);
                            for x in (min_x as usize)..(max_x as usize) {
                                let cov = covs[x].clamp(0.0, 1.0);
                                if cov <= 0.0 {
                                    continue;
                                }
                                let add = (cov * 255.0 + 0.5).clamp(0.0, 255.0) as u16;
                                let slot = &mut mask[row_off + x];
                                *slot = (u16::from(*slot) + add).min(255) as u8;
                            }
                        },
                    );
                }
                SvgNodeKind::Use { href, x, y, .. } => {
                    if use_depth >= MAX_USE_DEPTH {
                        continue;
                    }
                    if let Some(&target_idx) = self.doc.id_map.get(href) {
                        let ux = x.resolve(viewport.0);
                        let uy = y.resolve(viewport.1);
                        stack.push((
                            target_idx,
                            cur_ctm.multiply(Transform::translate(ux, uy)),
                            rule,
                            use_depth + 1,
                        ));
                    }
                }
                SvgNodeKind::Group => {
                    let mut c = n.first_child;
                    while let Some(cid) = c {
                        stack.push((cid, cur_ctm, rule, use_depth));
                        c = self.doc.nodes.get(cid as usize).and_then(|cn| cn.next_sibling);
                    }
                }
                _ => {}
            }
        }

        // Intersect with parent active clip mask (if any) in current scope.
        if let Some(parent_mask) = self.current_clip() {
            for (dst, &pm) in mask.iter_mut().zip(parent_mask.iter()) {
                *dst = ((u16::from(*dst) * u16::from(pm) + 127) / 255) as u8;
            }
        }

        Ok(Some(mask))
    }
}

/// Computes approximate user-space bounding box of a node subtree (for `objectBoundingBox` clipPaths).
fn compute_subtree_bbox(doc: &SvgDocument, root_idx: u32, viewport: (f64, f64)) -> Option<BBox> {
    let mut bbox: Option<BBox> = None;
    let mut stack: Vec<(u32, Transform, usize)> = vec![(root_idx, Transform::IDENTITY, 0)];
    let mut visits = 0usize;

    while let Some((nid, rel_tf, use_depth)) = stack.pop() {
        visits += 1;
        if visits > 4096 {
            break;
        }
        let Some(n) = doc.nodes.get(nid as usize) else {
            continue;
        };
        let cur_tf = if nid == root_idx {
            Transform::IDENTITY
        } else {
            let ls = doc.style_of(n.style_idx);
            if ls.display == Some(Display::None) {
                continue;
            }
            rel_tf.multiply(ls.css_transform.unwrap_or(n.transform))
        };

        match &n.kind {
            SvgNodeKind::Shape(shape) => {
                let path_owned: Option<Path>;
                let path = match shape {
                    ShapeKind::Path(p) => p,
                    _ => {
                        path_owned = Some(shape.to_path(viewport));
                        match path_owned.as_ref() {
                            Some(p) => p,
                            None => continue,
                        }
                    }
                };
                let subpaths = path.flatten(0.5);
                for sp in &subpaths {
                    for p in &sp.points {
                        let (tx, ty) = cur_tf.apply(p.x, p.y);
                        if !tx.is_finite() || !ty.is_finite() {
                            continue;
                        }
                        let pt_bb = BBox {
                            min_x: tx,
                            min_y: ty,
                            max_x: tx,
                            max_y: ty,
                        };
                        bbox = Some(match bbox {
                            Some(b) => b.union(pt_bb),
                            None => pt_bb,
                        });
                    }
                }
            }
            SvgNodeKind::Group | SvgNodeKind::Viewport { .. } => {
                let mut c = n.first_child;
                while let Some(cid) = c {
                    stack.push((cid, cur_tf, use_depth));
                    c = doc.nodes.get(cid as usize).and_then(|cn| cn.next_sibling);
                }
            }
            SvgNodeKind::Use { href, x, y, .. } if use_depth < MAX_USE_DEPTH => {
                if let Some(&tid) = doc.id_map.get(href) {
                    let t = cur_tf.multiply(Transform::translate(
                        x.resolve(viewport.0),
                        y.resolve(viewport.1),
                    ));
                    stack.push((tid, t, use_depth + 1));
                }
            }
            _ => {}
        }
    }
    bbox
}

// ============================================================================
// Anti-Aliased Scanline Rasterizer (8x Vertical Sub-Scanlines + Exact Horizontal)
// ============================================================================

#[derive(Clone, Copy)]
struct Edge {
    y0: f64,
    y1: f64,
    x0: f64,
    dx_dy: f64,
    dir: i8,
}

fn rasterize_subpaths<F>(
    subpaths: &[Subpath],
    ctm: Transform,
    fill_rule: FillRule,
    width: u32,
    height: u32,
    row_cov: &mut [f32],
    mut emit_row: F,
) where
    F: FnMut(u32, u32, u32, &[f32]),
{
    let w_f = f64::from(width);
    let h_f = f64::from(height);
    let mut edges: Vec<Edge> = Vec::new();
    let mut global_min_y = f64::INFINITY;
    let mut global_max_y = f64::NEG_INFINITY;

    for sp in subpaths {
        let len = sp.points.len();
        if len < 2 {
            continue;
        }
        // Implicitly close every subpath for fill rasterization (per SVG spec).
        for i in 0..len {
            let p0 = sp.points[i];
            let p1 = sp.points[(i + 1) % len];
            let (tx0, ty0) = ctm.apply(p0.x, p0.y);
            let (tx1, ty1) = ctm.apply(p1.x, p1.y);
            if !tx0.is_finite() || !ty0.is_finite() || !tx1.is_finite() || !ty1.is_finite() {
                continue;
            }
            let dy = ty1 - ty0;
            if dy.abs() < 1e-12 {
                continue;
            }
            let (y0, y1, x0, dx_dy, dir) = if ty0 < ty1 {
                (ty0, ty1, tx0, (tx1 - tx0) / dy, 1i8)
            } else {
                (ty1, ty0, tx1, (tx0 - tx1) / (-dy), -1i8)
            };
            if y1 <= 0.0 || y0 >= h_f {
                continue;
            }
            if y0 < global_min_y {
                global_min_y = y0;
            }
            if y1 > global_max_y {
                global_max_y = y1;
            }
            edges.push(Edge {
                y0,
                y1,
                x0,
                dx_dy,
                dir,
            });
        }
    }

    if edges.is_empty() {
        return;
    }

    edges.sort_unstable_by(|a, b| a.y0.total_cmp(&b.y0));

    let y_start = (global_min_y.floor().max(0.0) as u32).min(height);
    let y_end = (global_max_y.ceil().min(h_f).max(0.0) as u32).min(height);
    if y_start >= y_end {
        return;
    }

    let mut active: Vec<usize> = Vec::with_capacity(32);
    let mut crossings: Vec<(f64, i8)> = Vec::with_capacity(32);
    let mut next_edge = 0usize;

    for y in y_start..y_end {
        let mut row_min_x = width;
        let mut row_max_x = 0u32;

        for s in 0..SUBSAMPLES {
            let sy = f64::from(y) + ((s as f64) + 0.5) / (SUBSAMPLES as f64);

            while next_edge < edges.len() && edges[next_edge].y0 <= sy {
                if edges[next_edge].y1 > sy {
                    active.push(next_edge);
                }
                next_edge += 1;
            }

            // Retain edges still crossing `sy` and collect their X intersections.
            crossings.clear();
            let mut i = 0;
            while i < active.len() {
                let idx = active[i];
                let e = edges[idx];
                if e.y1 <= sy {
                    active.swap_remove(i);
                } else {
                    let x = e.x0 + (sy - e.y0) * e.dx_dy;
                    if x.is_finite() {
                        crossings.push((x, e.dir));
                    }
                    i += 1;
                }
            }

            if crossings.len() < 2 {
                continue;
            }

            crossings.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));

            let mut winding: i32 = 0;
            let mut span_start = 0.0f64;
            let mut inside = false;

            for &(x, dir) in &crossings {
                winding += i32::from(dir);
                let now_inside = match fill_rule {
                    FillRule::NonZero => winding != 0,
                    FillRule::EvenOdd => (winding & 1) != 0,
                };
                if !inside && now_inside {
                    span_start = x;
                    inside = true;
                } else if inside && !now_inside {
                    let x0 = span_start.clamp(0.0, w_f);
                    let x1 = x.clamp(0.0, w_f);
                    if x1 > x0 {
                        let px0 = (x0.floor() as u32).min(width);
                        let px1 = (x1.ceil() as u32).min(width);
                        if px0 < px1 {
                            if px0 < row_min_x {
                                row_min_x = px0;
                            }
                            if px1 > row_max_x {
                                row_max_x = px1;
                            }
                            let p0 = px0 as usize;
                            let p1 = px1 as usize;
                            if p0 + 1 == p1 {
                                row_cov[p0] += ((x1 - x0) as f32) * SUBSAMPLE_WEIGHT;
                            } else {
                                row_cov[p0] +=
                                    ((f64::from(px0 + 1) - x0) as f32) * SUBSAMPLE_WEIGHT;
                                for slot in &mut row_cov[(p0 + 1)..(p1 - 1)] {
                                    *slot += SUBSAMPLE_WEIGHT;
                                }
                                row_cov[p1 - 1] +=
                                    ((x1 - f64::from(px1 - 1)) as f32) * SUBSAMPLE_WEIGHT;
                            }
                        }
                    }
                    inside = false;
                }
            }
        }

        if row_min_x < row_max_x {
            emit_row(y, row_min_x, row_max_x, row_cov);
            row_cov[row_min_x as usize..row_max_x as usize].fill(0.0);
        }
    }
}

// ============================================================================
// Polyline Stroke Expansion (Caps, Joins, Miter Limit, Dasharray/Dashoffset)
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn expand_stroke(
    subpaths: &[Subpath],
    stroke_width: f64,
    linecap: LineCap,
    linejoin: LineJoin,
    miterlimit: f64,
    dasharray: Option<&[f64]>,
    dashoffset: f64,
    tol: f64,
) -> Vec<Subpath> {
    if !stroke_width.is_finite() || stroke_width <= 0.0 {
        return Vec::new();
    }
    let hw = stroke_width * 0.5;
    let miter_limit = if miterlimit.is_finite() && miterlimit >= 1.0 {
        miterlimit
    } else {
        4.0
    };

    let dashed_owned: Option<Vec<Subpath>> =
        dasharray.and_then(|da| apply_dash_array(subpaths, da, dashoffset));
    let work_subpaths: &[Subpath] = dashed_owned.as_deref().unwrap_or(subpaths);

    let mut out: Vec<Subpath> = Vec::new();

    for sp in work_subpaths {
        if out.len() >= MAX_STROKE_RINGS || sp.points.is_empty() {
            break;
        }
        // Remove consecutive duplicate vertices.
        let mut pts: Vec<Point> = Vec::with_capacity(sp.points.len());
        for &p in &sp.points {
            if !p.is_finite() {
                continue;
            }
            if let Some(&last) = pts.last()
                && (p.x - last.x).hypot(p.y - last.y) < 1e-9
            {
                continue;
            }
            pts.push(p);
        }
        if sp.closed && pts.len() > 1 {
            let first = pts[0];
            if let Some(&last) = pts.last()
                && (first.x - last.x).hypot(first.y - last.y) < 1e-9
            {
                pts.pop();
            }
        }
        if pts.is_empty() {
            continue;
        }

        // Zero-length subpath: draw square or circle cap if specified.
        if pts.len() == 1 {
            let p = pts[0];
            match linecap {
                LineCap::Butt => {}
                LineCap::Square => {
                    push_ccw_ring(
                        &mut out,
                        vec![
                            Point::new(p.x - hw, p.y - hw),
                            Point::new(p.x + hw, p.y - hw),
                            Point::new(p.x + hw, p.y + hw),
                            Point::new(p.x - hw, p.y + hw),
                        ],
                    );
                }
                LineCap::Round => {
                    emit_circle_ring(&mut out, p, hw, tol);
                }
            }
            continue;
        }

        #[derive(Clone, Copy)]
        struct Seg {
            a: Point,
            b: Point,
            tx: f64,
            ty: f64,
            nx: f64,
            ny: f64,
        }

        let seg_count = if sp.closed { pts.len() } else { pts.len() - 1 };
        let mut segs: Vec<Seg> = Vec::with_capacity(seg_count);
        for i in 0..seg_count {
            let a = pts[i];
            let b = pts[(i + 1) % pts.len()];
            let dx = b.x - a.x;
            let dy = b.y - a.y;
            let len = dx.hypot(dy);
            if len < 1e-12 {
                continue;
            }
            let tx = dx / len;
            let ty = dy / len;
            let nx = -ty;
            let ny = tx;
            segs.push(Seg {
                a,
                b,
                tx,
                ty,
                nx,
                ny,
            });
        }
        if segs.is_empty() {
            continue;
        }

        // Emit one consistently wound quad per segment.
        for seg in &segs {
            if out.len() >= MAX_STROKE_RINGS {
                break;
            }
            let ox = seg.nx * hw;
            let oy = seg.ny * hw;
            push_ccw_ring(
                &mut out,
                vec![
                    Point::new(seg.a.x + ox, seg.a.y + oy),
                    Point::new(seg.a.x - ox, seg.a.y - oy),
                    Point::new(seg.b.x - ox, seg.b.y - oy),
                    Point::new(seg.b.x + ox, seg.b.y + oy),
                ],
            );
        }

        // Emit line joins at every interior vertex (and closing vertex for closed subpaths).
        let join_count = if sp.closed {
            segs.len()
        } else {
            segs.len().saturating_sub(1)
        };
        for i in 0..join_count {
            if out.len() >= MAX_STROKE_RINGS {
                break;
            }
            let s1 = segs[i];
            let s2 = segs[(i + 1) % segs.len()];
            emit_join(
                &mut out,
                s1.b,
                (s1.tx, s1.ty),
                (s1.nx, s1.ny),
                (s2.tx, s2.ty),
                (s2.nx, s2.ny),
                hw,
                linejoin,
                miter_limit,
                tol,
            );
        }

        // Emit line caps at the two open endpoints of an open subpath.
        if !sp.closed && out.len() < MAX_STROKE_RINGS {
            let first = segs[0];
            let last = segs[segs.len() - 1];
            emit_cap(
                &mut out,
                first.a,
                (-first.tx, -first.ty),
                (-first.nx, -first.ny),
                hw,
                linecap,
                tol,
            );
            emit_cap(
                &mut out,
                last.b,
                (last.tx, last.ty),
                (last.nx, last.ny),
                hw,
                linecap,
                tol,
            );
        }
    }

    out
}

#[allow(clippy::too_many_arguments)]
fn emit_join(
    out: &mut Vec<Subpath>,
    p: Point,
    t1: (f64, f64),
    n1: (f64, f64),
    t2: (f64, f64),
    n2: (f64, f64),
    hw: f64,
    linejoin: LineJoin,
    miter_limit: f64,
    tol: f64,
) {
    let cross = t1.0 * t2.1 - t1.1 * t2.0;
    let dot = (t1.0 * t2.0 + t1.1 * t2.1).clamp(-1.0, 1.0);

    // Nearly straight continuation: no visible join gap.
    if cross.abs() < 1e-9 && dot > 0.0 {
        return;
    }

    // 180-degree reversal: round join draws a semicircle; miter/bevel draws nothing extra.
    if cross.abs() < 1e-9 && dot < 0.0 {
        if linejoin == LineJoin::Round {
            emit_arc_fan(out, p, (n1.0, n1.1), (-n1.0, -n1.1), hw, tol, false);
        }
        return;
    }

    // Select outer normal side.
    let (o1, o2, sweep_ccw) = if cross > 0.0 {
        ((-n1.0, -n1.1), (-n2.0, -n2.1), true)
    } else {
        ((n1.0, n1.1), (n2.0, n2.1), false)
    };

    let a = Point::new(p.x + o1.0 * hw, p.y + o1.1 * hw);
    let b = Point::new(p.x + o2.0 * hw, p.y + o2.1 * hw);

    match linejoin {
        LineJoin::Bevel => {
            push_ccw_ring(out, vec![p, a, b]);
        }
        LineJoin::Miter => {
            let denom = 1.0 + dot;
            if denom > 1e-12 && denom * 0.5 * miter_limit * miter_limit >= 1.0 {
                let scale = hw / denom;
                let m = Point::new(p.x + (o1.0 + o2.0) * scale, p.y + (o1.1 + o2.1) * scale);
                if m.is_finite() {
                    push_ccw_ring(out, vec![p, a, m, b]);
                    return;
                }
            }
            // Exceeded miter-limit: fall back to bevel per SVG spec.
            push_ccw_ring(out, vec![p, a, b]);
        }
        LineJoin::Round => {
            emit_arc_fan(out, p, o1, o2, hw, tol, sweep_ccw);
        }
    }
}

fn emit_cap(
    out: &mut Vec<Subpath>,
    p: Point,
    dir: (f64, f64),
    normal: (f64, f64),
    hw: f64,
    linecap: LineCap,
    tol: f64,
) {
    match linecap {
        LineCap::Butt => {}
        LineCap::Square => {
            let nx = normal.0 * hw;
            let ny = normal.1 * hw;
            let dx = dir.0 * hw;
            let dy = dir.1 * hw;
            push_ccw_ring(
                out,
                vec![
                    Point::new(p.x + nx, p.y + ny),
                    Point::new(p.x - nx, p.y - ny),
                    Point::new(p.x - nx + dx, p.y - ny + dy),
                    Point::new(p.x + nx + dx, p.y + ny + dy),
                ],
            );
        }
        LineCap::Round => {
            // Semicircle from -normal around +dir to +normal.
            let start_ang = (-normal.1).atan2(-normal.0);
            let steps = arc_steps(PI, hw, tol);
            let mut ring = Vec::with_capacity(steps + 2);
            ring.push(p);
            for i in 0..=steps {
                let frac = (i as f64) / (steps as f64);
                let ang = start_ang + frac * PI;
                let (s, c) = ang.sin_cos();
                // Verify midpoint faces `dir`; flip sweep sign if needed.
                let px = p.x + c * hw;
                let py = p.y + s * hw;
                ring.push(Point::new(px, py));
            }
            // Check midpoint orientation against `dir`.
            let mid = ring[ring.len() / 2];
            if (mid.x - p.x) * dir.0 + (mid.y - p.y) * dir.1 < 0.0 {
                ring.truncate(1);
                for i in 0..=steps {
                    let frac = (i as f64) / (steps as f64);
                    let ang = start_ang - frac * PI;
                    let (s, c) = ang.sin_cos();
                    ring.push(Point::new(p.x + c * hw, p.y + s * hw));
                }
            }
            push_ccw_ring(out, ring);
        }
    }
}

fn emit_arc_fan(
    out: &mut Vec<Subpath>,
    center: Point,
    o1: (f64, f64),
    o2: (f64, f64),
    radius: f64,
    tol: f64,
    positive_sweep: bool,
) {
    let a1 = o1.1.atan2(o1.0);
    let a2 = o2.1.atan2(o2.0);
    let mut delta = a2 - a1;
    if positive_sweep {
        while delta < 0.0 {
            delta += TAU;
        }
        while delta > TAU {
            delta -= TAU;
        }
    } else {
        while delta > 0.0 {
            delta -= TAU;
        }
        while delta < -TAU {
            delta += TAU;
        }
    }
    let steps = arc_steps(delta.abs(), radius, tol);
    let mut ring = Vec::with_capacity(steps + 2);
    ring.push(center);
    for i in 0..=steps {
        let ang = a1 + delta * ((i as f64) / (steps as f64));
        let (s, c) = ang.sin_cos();
        ring.push(Point::new(center.x + c * radius, center.y + s * radius));
    }
    push_ccw_ring(out, ring);
}

fn emit_circle_ring(out: &mut Vec<Subpath>, center: Point, radius: f64, tol: f64) {
    let steps = arc_steps(TAU, radius, tol).max(8);
    let mut ring = Vec::with_capacity(steps);
    for i in 0..steps {
        let ang = TAU * ((i as f64) / (steps as f64));
        let (s, c) = ang.sin_cos();
        ring.push(Point::new(center.x + c * radius, center.y + s * radius));
    }
    push_ccw_ring(out, ring);
}

#[inline]
fn arc_steps(angle: f64, radius: f64, tol: f64) -> usize {
    if !radius.is_finite() || radius <= 1e-9 {
        return 2;
    }
    let step = if radius > tol {
        (2.0 * (1.0 - tol / radius).clamp(-1.0, 1.0).acos()).max(0.05)
    } else {
        FRAC_PI_2
    };
    (angle / step).ceil().clamp(2.0, 64.0) as usize
}

/// Ensures consistent positive winding on an emitted stroke polygon ring.
fn push_ccw_ring(out: &mut Vec<Subpath>, mut pts: Vec<Point>) {
    if pts.len() < 3 {
        return;
    }
    let mut area2 = 0.0;
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        area2 += a.x * b.y - b.x * a.y;
    }
    if !area2.is_finite() || area2.abs() < 1e-14 {
        return;
    }
    if area2 < 0.0 {
        pts.reverse();
    }
    out.push(Subpath {
        points: pts,
        closed: true,
    });
}

/// Splits subpaths according to `stroke-dasharray` and `stroke-dashoffset`.
/// Returns `None` if the dash array should be treated as a solid stroke.
fn apply_dash_array(
    subpaths: &[Subpath],
    raw_pattern: &[f64],
    dashoffset: f64,
) -> Option<Vec<Subpath>> {
    if raw_pattern.is_empty() || raw_pattern.iter().any(|&v| !v.is_finite() || v < 0.0) {
        return None;
    }
    let mut pattern: Vec<f64> = Vec::with_capacity(if raw_pattern.len() % 2 == 1 {
        raw_pattern.len() * 2
    } else {
        raw_pattern.len()
    });
    pattern.extend_from_slice(raw_pattern);
    if pattern.len() % 2 == 1 {
        pattern.extend_from_slice(raw_pattern);
    }
    let pattern_len: f64 = pattern.iter().sum();
    if !pattern_len.is_finite() || pattern_len <= 1e-9 {
        return None;
    }

    let init_offset = if dashoffset.is_finite() {
        dashoffset.rem_euclid(pattern_len)
    } else {
        0.0
    };

    let mut init_idx = 0usize;
    let mut rem_off = init_offset;
    while init_idx < pattern.len() && rem_off >= pattern[init_idx] {
        rem_off -= pattern[init_idx];
        init_idx = (init_idx + 1) % pattern.len();
    }
    let init_rem = (pattern[init_idx] - rem_off).max(0.0);

    let mut out: Vec<Subpath> = Vec::new();

    for sp in subpaths {
        if out.len() >= MAX_DASH_SEGMENTS || sp.points.len() < 2 {
            continue;
        }
        let mut dash_idx = init_idx;
        let mut dash_rem = init_rem;
        let mut drawing = dash_idx.is_multiple_of(2);
        let mut cur_dash: Vec<Point> = Vec::new();

        let seg_count = if sp.closed {
            sp.points.len()
        } else {
            sp.points.len() - 1
        };

        for i in 0..seg_count {
            if out.len() >= MAX_DASH_SEGMENTS {
                break;
            }
            let a = sp.points[i];
            let b = sp.points[(i + 1) % sp.points.len()];
            let dx = b.x - a.x;
            let dy = b.y - a.y;
            let total_len = dx.hypot(dy);
            if !total_len.is_finite() || total_len <= 1e-12 {
                continue;
            }

            let mut dist = 0.0f64;
            let mut guard = 0usize;
            while dist < total_len - 1e-12 && out.len() < MAX_DASH_SEGMENTS && guard < 10_000 {
                guard += 1;
                let seg_rem = total_len - dist;
                let step = seg_rem.min(dash_rem);
                let t0 = dist / total_len;
                let t1 = (dist + step) / total_len;
                let p0 = Point::new(a.x + dx * t0, a.y + dy * t0);
                let p1 = Point::new(a.x + dx * t1, a.y + dy * t1);

                if drawing {
                    if cur_dash.is_empty() {
                        cur_dash.push(p0);
                    }
                    cur_dash.push(p1);
                }

                dist += step;
                dash_rem -= step;

                if dash_rem <= 1e-12 {
                    if drawing && !cur_dash.is_empty() {
                        out.push(Subpath {
                            points: std::mem::take(&mut cur_dash),
                            closed: false,
                        });
                    }
                    dash_idx = (dash_idx + 1) % pattern.len();
                    drawing = dash_idx.is_multiple_of(2);
                    dash_rem = pattern[dash_idx];
                    // Handle zero-length dash/gap entries without spinning forever.
                    let mut zero_guard = 0usize;
                    while dash_rem <= 1e-12 && zero_guard < pattern.len() {
                        if drawing {
                            out.push(Subpath {
                                points: vec![p1],
                                closed: false,
                            });
                        }
                        dash_idx = (dash_idx + 1) % pattern.len();
                        drawing = dash_idx.is_multiple_of(2);
                        dash_rem = pattern[dash_idx];
                        zero_guard += 1;
                    }
                }
            }
        }

        if drawing && !cur_dash.is_empty() && out.len() < MAX_DASH_SEGMENTS {
            out.push(Subpath {
                points: cur_dash,
                closed: false,
            });
        }
    }

    Some(out)
}
