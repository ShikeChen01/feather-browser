//! Fonts, pictures and text measurement: everything that needs a handle
//! from the drawing layer. This side stays on the caller's thread; layout
//! proper works on the plain numbers gathered here ([`FontInfo`],
//! [`ImageInfo`], advances).

use std::collections::HashMap;

use feather_dom::NodeId;
use feather_gfx::{Font, FontDesc, FontLibrary, Image};
use feather_style::{ComputedStyle, FontFamily, FontStyle};

use crate::Images;
use crate::paint::{Cmd, DisplayList};
use crate::tree::{BgInfo, FontInfo, ImageInfo};

/// No picture.
pub(crate) const NO_IMAGE: u32 = u32::MAX;

/// Maximum rasterized device-pixel edge requested for a vector (SVG) picture.
const MAX_VECTOR_DIM: u32 = 8192;

/// Largest pre-tiled background bitmap, in pixels (four bytes each): keeps a
/// narrow repeating strip from inflating memory.
const MAX_TILE_PIXELS: u64 = 1024 * 1024;

/// Words longer than this many bytes are measured each time: they do not
/// repeat often enough to be worth keeping.
const MAX_CACHED_WORD: usize = 48;

/// The most bytes of words (text and advances) kept while laying out. A
/// page with more distinct words than fit starts the cache again empty, so
/// it holds at most this much however long the page is.
const MAX_WORD_CACHE_BYTES: usize = 4 << 20;

enum ImageSpec {
    /// A picture from [`Images`] at `address`, with probed intrinsic size.
    Source {
        address: String,
        width: u32,
        height: u32,
        vector: bool,
    },
    /// An inline `<svg>` element rasterized on demand via [`Images::inline_svg_scaled`].
    InlineSvg { node: NodeId },
    /// A `<canvas>` element whose backing bitmap (`width` by `height`
    /// pixels, already capped) is asked for with [`Images::canvas_bitmap`]
    /// when it is drawn. A canvas without one is transparent.
    Canvas {
        node: NodeId,
        width: u32,
        height: u32,
    },
    /// A repeating background made of `copies_x` by `copies_y` copies of
    /// `source` (an index into `image_specs`, always a [`ImageSpec::Source`]).
    Tile {
        source: u32,
        copies_x: u32,
        copies_y: u32,
    },
}

pub(crate) struct Resources<'a> {
    library: &'a FontLibrary,
    images_source: &'a dyn Images,
    /// One per font id; `None` when the drawing layer could not make it.
    pub fonts: Vec<Option<Font>>,
    pub infos: Vec<FontInfo>,
    by_desc: HashMap<FontDesc, u32>,
    /// By the address of the style's font group: styles that share the
    /// group share the font without building a description.
    by_group: HashMap<usize, u32>,
    pub image_infos: Vec<ImageInfo>,
    image_specs: Vec<ImageSpec>,
    image_ids: HashMap<String, u32>,
    inline_svg_ids: HashMap<NodeId, u32>,
    /// Pictures made of copies of a small one, by picture and by which
    /// way it repeats.
    tiles: HashMap<(u32, bool, bool), u32>,
    /// Measured words: hash of (font, word) to where the word and its
    /// advances are kept.
    words: HashMap<u64, CachedWord>,
    word_text: String,
    word_advances: Vec<f32>,
    /// Calls into the drawing layer, for the record.
    pub measure_calls: u32,
}

#[derive(Clone, Copy)]
struct CachedWord {
    font: u32,
    text: u32,
    len: u32,
    advances: u32,
}

fn hash_word(font: u32, word: &str) -> u64 {
    // FNV-1a over the bytes, then the font; folded once more at the end.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in word.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash ^= u64::from(font).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    hash ^ (hash >> 29)
}

impl<'a> Resources<'a> {
    pub(crate) fn new(library: &'a FontLibrary, images: &'a dyn Images) -> Resources<'a> {
        Resources {
            library,
            images_source: images,
            fonts: Vec::new(),
            infos: Vec::new(),
            by_desc: HashMap::new(),
            by_group: HashMap::new(),
            image_infos: Vec::new(),
            image_specs: Vec::new(),
            image_ids: HashMap::new(),
            inline_svg_ids: HashMap::new(),
            tiles: HashMap::new(),
            words: HashMap::new(),
            word_text: String::new(),
            word_advances: Vec::new(),
            measure_calls: 0,
        }
    }

    /// The font a style selects.
    pub(crate) fn font_for(&mut self, style: &ComputedStyle) -> u32 {
        let group = std::sync::Arc::as_ptr(&style.font) as usize;
        if let Some(&id) = self.by_group.get(&group) {
            return id;
        }
        let families: Vec<&str> = style
            .font
            .family
            .iter()
            .map(|family| match family {
                FontFamily::Named(name) => &**name,
                FontFamily::Generic(generic) => generic.as_css(),
            })
            .collect();
        let size = if style.font.size.is_finite() {
            style.font.size.clamp(0.0, 10_000.0)
        } else {
            16.0
        };
        let desc = FontDesc::new(&families, size)
            .weight(style.font.weight.clamp(1, 999))
            .italic(style.font.style != FontStyle::Normal);
        let id = match self.by_desc.get(&desc) {
            Some(&id) => id,
            None => {
                let id = self.make_font(&desc);
                self.by_desc.insert(desc, id);
                id
            }
        };
        self.by_group.insert(group, id);
        id
    }

    fn make_font(&mut self, desc: &FontDesc) -> u32 {
        let font = Font::with_library(desc, self.library)
            .or_else(|_| Font::new(desc))
            .or_else(|_| Font::new(&FontDesc::new(&["serif"], desc.size)))
            .ok();
        let info = match &font {
            Some(font) => {
                let metrics = font.metrics();
                let clean = |value: f32| if value.is_finite() { value } else { 0.0 };
                let ascent = clean(metrics.ascent).max(0.0).round();
                let descent = clean(metrics.descent).max(0.0).round();
                let gap = clean(metrics.line_gap).max(0.0).round();
                self.measure_calls += 1;
                let space = font.width(" ").map(clean).unwrap_or(0.0);
                FontInfo {
                    ascent,
                    descent,
                    line_spacing: ascent + descent + gap,
                    x_height: clean(metrics.x_height),
                    size: desc.size,
                    space,
                    underline_offset: clean(metrics.underline_offset),
                    underline_thickness: clean(metrics.underline_thickness),
                    strike_offset: clean(metrics.strikethrough_offset),
                }
            }
            None => FontInfo {
                size: desc.size,
                ..FontInfo::default()
            },
        };
        let id = self.fonts.len() as u32;
        self.fonts.push(font);
        self.infos.push(info);
        id
    }

    /// The picture at an address as the page wrote it, or [`NO_IMAGE`].
    /// Only probes its intrinsic size; pixels are decoded later, at the size
    /// the display list draws them.
    pub(crate) fn image(&mut self, address: &str) -> u32 {
        let address = address.trim();
        if let Some(&id) = self.image_ids.get(address) {
            return id;
        }
        let id = match self.images_source.image_size(address) {
            Some((width, height)) if width > 0 && height > 0 => {
                let id = self.image_specs.len() as u32;
                let vector = self.images_source.is_vector(address);
                self.image_infos.push(ImageInfo {
                    width: width as f32,
                    height: height as f32,
                });
                self.image_specs.push(ImageSpec::Source {
                    address: address.to_string(),
                    width,
                    height,
                    vector,
                });
                id
            }
            _ => NO_IMAGE,
        };
        self.image_ids.insert(address.to_string(), id);
        id
    }

    /// An inline `<svg>` element probed via [`Images::inline_svg_size`], or
    /// [`NO_IMAGE`] if not rasterizable.
    pub(crate) fn inline_svg(&mut self, node: NodeId) -> u32 {
        if let Some(&id) = self.inline_svg_ids.get(&node) {
            return id;
        }
        let id = match self.images_source.inline_svg_size(node) {
            Some((width, height)) if width > 0 && height > 0 => {
                let id = self.image_specs.len() as u32;
                self.image_infos.push(ImageInfo {
                    width: width as f32,
                    height: height as f32,
                });
                self.image_specs.push(ImageSpec::InlineSvg { node });
                id
            }
            _ => NO_IMAGE,
        };
        self.inline_svg_ids.insert(node, id);
        id
    }

    /// A `<canvas>` element whose intrinsic size is `width` by `height` CSS
    /// pixels. Its backing bitmap is capped to [`MAX_CANVAS_PIXELS`]
    /// (keeping its shape) and only asked for if the canvas is drawn.
    pub(crate) fn canvas(&mut self, node: NodeId, width: u32, height: u32) -> u32 {
        let id = self.image_specs.len() as u32;
        self.image_infos.push(ImageInfo {
            width: width as f32,
            height: height as f32,
        });
        let (width, height) = canvas_bitmap_size(width, height);
        self.image_specs.push(ImageSpec::Canvas {
            node,
            width,
            height,
        });
        id
    }

    /// A `<video>` element: its live frame when available, else its loaded
    /// `poster` image if present, else a 300 by 150 placeholder canvas.
    pub(crate) fn video(&mut self, node: NodeId, poster: Option<&str>) -> u32 {
        if let Some((width, height)) = self
            .images_source
            .video_size(node)
            .filter(|&(w, h)| w > 0 && h > 0)
        {
            return self.canvas(node, width, height);
        }
        if let Some(poster_url) = poster
            && !poster_url.is_empty()
        {
            let poster_id = self.image(poster_url);
            if poster_id != NO_IMAGE {
                return poster_id;
            }
        }
        self.canvas(node, 300, 150)
    }

    /// The background picture at an address, ready to be tiled the way
    /// it repeats.
    pub(crate) fn background(
        &mut self,
        address: &str,
        repeat_x: bool,
        repeat_y: bool,
    ) -> Option<BgInfo> {
        /// A picture narrower than this is drawn as one of several copies
        /// at least this wide.
        const SMALL: f32 = 64.0;
        const TILE: f32 = 256.0;
        let image = self.image(address);
        let info = *self.image_infos.get(image as usize)?;
        let mut bg = BgInfo {
            image,
            raw_image: image,
            w: info.width,
            h: info.height,
            tile_w: info.width,
            tile_h: info.height,
        };
        let copies_x = if repeat_x && info.width < SMALL {
            (TILE / info.width).ceil() as u32
        } else {
            1
        };
        let copies_y = if repeat_y && info.height < SMALL {
            (TILE / info.height).ceil() as u32
        } else {
            1
        };
        if copies_x == 1 && copies_y == 1 {
            return Some(bg);
        }
        let key = (image, repeat_x, repeat_y);
        let tile = match self.tiles.get(&key) {
            Some(&tile) => tile,
            None => {
                let (w, h) = match self.image_specs.get(image as usize) {
                    Some(&ImageSpec::Source { width, height, .. }) => (width, height),
                    _ => return Some(bg),
                };
                let (Some(tile_w), Some(tile_h)) =
                    (w.checked_mul(copies_x), h.checked_mul(copies_y))
                else {
                    return Some(bg);
                };
                if u64::from(tile_w) * u64::from(tile_h) > MAX_TILE_PIXELS {
                    return Some(bg);
                }
                let id = self.image_specs.len() as u32;
                self.image_infos.push(ImageInfo {
                    width: tile_w as f32,
                    height: tile_h as f32,
                });
                self.image_specs.push(ImageSpec::Tile {
                    source: image,
                    copies_x,
                    copies_y,
                });
                self.tiles.insert(key, id);
                id
            }
        };
        if tile != image
            && let Some(tile_info) = self.image_infos.get(tile as usize)
        {
            bg.image = tile;
            bg.tile_w = tile_info.width;
            bg.tile_h = tile_info.height;
        }
        Some(bg)
    }

    /// Decodes only the pictures actually referenced by painted commands in
    /// `list`, each at the largest device-pixel dimensions needed across the
    /// page at `scale`, builds any needed pre-tiled background bitmaps, and
    /// remaps image indices in `list` to the returned compact table.
    pub(crate) fn resolve_images(&self, list: &mut DisplayList, scale: f32) -> Vec<Image> {
        let count = self.image_specs.len();
        if count == 0 {
            return Vec::new();
        }
        let mut needed: Vec<Option<(u32, u32)>> = vec![None; count];
        let mut zero_clip = 0u32;
        for cmd in &list.cmds {
            match *cmd {
                Cmd::PushClip { w, h, .. } => {
                    if zero_clip > 0 || !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
                        zero_clip += 1;
                    }
                }
                Cmd::PopClip => {
                    zero_clip = zero_clip.saturating_sub(1);
                }
                Cmd::PushRoundedClip(index) => {
                    let empty = list
                        .rounded_clips
                        .get(index as usize)
                        .is_none_or(|c| {
                            !c.rect[2].is_finite()
                                || !c.rect[3].is_finite()
                                || c.rect[2] <= 0.0
                                || c.rect[3] <= 0.0
                        });
                    if zero_clip > 0 || empty {
                        zero_clip += 1;
                    }
                }
                Cmd::PopRoundedClip => {
                    zero_clip = zero_clip.saturating_sub(1);
                }
                Cmd::PushClipPath(index) => {
                    let empty = list
                        .clip_paths
                        .get(index as usize)
                        .is_none_or(|c| {
                            !c.bounds[2].is_finite()
                                || !c.bounds[3].is_finite()
                                || c.bounds[2] <= 0.0
                                || c.bounds[3] <= 0.0
                        });
                    if zero_clip > 0 || empty {
                        zero_clip += 1;
                    }
                }
                Cmd::PopClipPath => {
                    zero_clip = zero_clip.saturating_sub(1);
                }
                _ if zero_clip > 0 => {}
                Cmd::Image { image, w, h, .. } => {
                    if w > 0.0 && h > 0.0 {
                        let target = match self.image_specs.get(image as usize) {
                            Some(&ImageSpec::Source {
                                width,
                                height,
                                vector: false,
                                ..
                            }) => Some((target_dim(w, scale, width), target_dim(h, scale, height))),
                            Some(&ImageSpec::Source { vector: true, .. })
                            | Some(&ImageSpec::InlineSvg { .. }) => {
                                Some((target_vector_dim(w, scale), target_vector_dim(h, scale)))
                            }
                            Some(&ImageSpec::Canvas { width, height, .. }) => Some((width, height)),
                            _ => None,
                        };
                        if let Some((tw, th)) = target {
                            let slot = &mut needed[image as usize];
                            *slot = Some(match *slot {
                                Some((pw, ph)) => (pw.max(tw), ph.max(th)),
                                None => (tw, th),
                            });
                        }
                    }
                }
                Cmd::Tile(index) => {
                    let Some(tile) = list.tiles.get(index as usize) else {
                        continue;
                    };
                    if tile.size[0] <= 0.0 || tile.size[1] <= 0.0 {
                        continue;
                    }
                    match self.image_specs.get(tile.image as usize) {
                        Some(&ImageSpec::Source {
                            width,
                            height,
                            vector,
                            ..
                        }) => {
                            let (tw, th) = if vector {
                                (
                                    target_vector_dim(tile.size[0], scale),
                                    target_vector_dim(tile.size[1], scale),
                                )
                            } else {
                                (
                                    target_dim(tile.size[0], scale, width),
                                    target_dim(tile.size[1], scale, height),
                                )
                            };
                            let slot = &mut needed[tile.image as usize];
                            *slot = Some(match *slot {
                                Some((pw, ph)) => (pw.max(tw), ph.max(th)),
                                None => (tw, th),
                            });
                        }
                        Some(&ImageSpec::Tile { .. }) => {
                            needed[tile.image as usize] = Some((1, 1));
                        }
                        Some(&ImageSpec::InlineSvg { .. } | &ImageSpec::Canvas { .. }) | None => {}
                    }
                }
                _ => {}
            }
        }

        let mut resolved: Vec<Option<Image>> = vec![None; count];
        for (index, spec) in self.image_specs.iter().enumerate() {
            match spec {
                ImageSpec::Source { address, .. } => {
                    if let Some((tw, th)) = needed[index] {
                        resolved[index] = self.images_source.image_scaled(address, tw, th);
                    }
                }
                ImageSpec::InlineSvg { node } => {
                    if let Some((tw, th)) = needed[index] {
                        resolved[index] = self.images_source.inline_svg_scaled(*node, tw, th);
                    }
                }
                ImageSpec::Canvas {
                    node,
                    width,
                    height,
                } => {
                    if needed[index].is_some() && *width > 0 && *height > 0 {
                        resolved[index] = self
                            .images_source
                            .canvas_bitmap(*node, *width, *height)
                            .filter(|image| image.width() > 0 && image.height() > 0);
                    }
                }
                ImageSpec::Tile { .. } => {}
            }
        }

        let mut tile_fallback: Vec<Option<(u32, f32, f32)>> = vec![None; count];
        for (index, spec) in self.image_specs.iter().enumerate() {
            if let &ImageSpec::Tile {
                source,
                copies_x,
                copies_y,
            } = spec
                && needed[index].is_some()
                && let Some(ImageSpec::Source {
                    address,
                    width: sw,
                    height: sh,
                    ..
                }) = self.image_specs.get(source as usize)
            {
                let (sw, sh) = (*sw, *sh);
                let src_img = match resolved.get(source as usize).and_then(Option::as_ref) {
                    Some(img) if img.width() == sw && img.height() == sh => Some(img.clone()),
                    _ => self.images_source.image_scaled(address, sw, sh),
                };
                if let Some(src_img) = src_img {
                    if let Some(tiled) = make_tile_image(&src_img, copies_x, copies_y) {
                        resolved[index] = Some(tiled);
                    } else {
                        tile_fallback[index] = Some((source, sw as f32, sh as f32));
                        resolved[source as usize] = Some(src_img);
                    }
                }
            }
        }

        let mut images = Vec::new();
        let mut remap = vec![NO_IMAGE; count];
        for (index, slot) in resolved.into_iter().enumerate() {
            if let Some(image) = slot {
                remap[index] = images.len() as u32;
                images.push(image);
            }
        }

        for cmd in &mut list.cmds {
            if let Cmd::Image { image, .. } = cmd {
                *image = remap.get(*image as usize).copied().unwrap_or(NO_IMAGE);
            }
        }
        for tile in &mut list.tiles {
            if let Some((source, sw, sh)) = tile_fallback
                .get(tile.image as usize)
                .copied()
                .flatten()
            {
                tile.image = remap.get(source as usize).copied().unwrap_or(NO_IMAGE);
                tile.size = [sw, sh];
            } else {
                tile.image = remap.get(tile.image as usize).copied().unwrap_or(NO_IMAGE);
            }
        }

        images
    }

    /// Lets go of the measured words: nothing is measured once the box
    /// tree is made.
    pub(crate) fn forget_words(&mut self) {
        self.words = HashMap::new();
        self.word_text = String::new();
        self.word_advances = Vec::new();
    }

    /// Appends to `out` the advance of every `char` of `text` in the font.
    /// Words are measured apart (kerning does not reach across a space),
    /// so that a word seen before costs nothing.
    pub(crate) fn measure(&mut self, font: u32, text: &str, out: &mut Vec<f32>) {
        let space = self.infos.get(font as usize).map_or(0.0, |info| info.space);
        let mut rest = text;
        while !rest.is_empty() {
            if let Some(stripped) = rest.strip_prefix(' ') {
                out.push(space);
                rest = stripped;
                continue;
            }
            let end = rest.find(' ').unwrap_or(rest.len());
            let (word, tail) = rest.split_at(end);
            self.measure_word(font, word, out);
            rest = tail;
        }
    }

    fn measure_word(&mut self, font: u32, word: &str, out: &mut Vec<f32>) {
        let cacheable = word.len() <= MAX_CACHED_WORD;
        let key = hash_word(font, word);
        if cacheable && let Some(cached) = self.words.get(&key).copied() {
            let start = cached.text as usize;
            if cached.font == font
                && self.word_text.get(start..start + cached.len as usize) == Some(word)
            {
                let count = word.chars().count();
                let from = cached.advances as usize;
                if let Some(advances) = self.word_advances.get(from..from + count) {
                    out.extend_from_slice(advances);
                    return;
                }
            }
        }
        let before = out.len();
        let count = word.chars().count();
        let measured = match self.fonts.get(font as usize) {
            Some(Some(handle)) => {
                self.measure_calls += 1;
                handle.measure(word).ok()
            }
            _ => None,
        };
        match measured {
            Some(metrics) if metrics.advances.len() == count + 1 => {
                for pair in metrics.advances.windows(2) {
                    let advance = pair[1] - pair[0];
                    out.push(if advance.is_finite() {
                        advance.max(0.0)
                    } else {
                        0.0
                    });
                }
            }
            _ => out.extend(std::iter::repeat_n(0.0, count)),
        }
        if cacheable && !self.words.contains_key(&key) {
            let bytes = self.word_text.len()
                + self.word_advances.len() * std::mem::size_of::<f32>()
                + self.words.len() * (std::mem::size_of::<(u64, CachedWord)>() + 8);
            if bytes > MAX_WORD_CACHE_BYTES {
                self.words.clear();
                self.word_text.clear();
                self.word_advances.clear();
            }
            let cached = CachedWord {
                font,
                text: self.word_text.len() as u32,
                len: word.len() as u32,
                advances: self.word_advances.len() as u32,
            };
            self.word_text.push_str(word);
            self.word_advances.extend_from_slice(&out[before..]);
            self.words.insert(key, cached);
        }
    }
}

/// The most pixels a canvas's backing bitmap has (four bytes each: 64 MiB).
pub(crate) const MAX_CANVAS_PIXELS: u64 = 4096 * 4096;

/// The size of the backing bitmap of a canvas `width` by `height` CSS
/// pixels: the same, scaled down to keep its shape within
/// [`MAX_CANVAS_PIXELS`]; 0 by 0 for an empty canvas.
pub(crate) fn canvas_bitmap_size(width: u32, height: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (0, 0);
    }
    let area = u64::from(width) * u64::from(height);
    if area <= MAX_CANVAS_PIXELS {
        return (width, height);
    }
    let k = (MAX_CANVAS_PIXELS as f64 / area as f64).sqrt();
    let scale = |side: u32| ((f64::from(side) * k).floor() as u32).max(1);
    (scale(width), scale(height))
}

/// Device-pixel dimension for drawing `css` CSS pixels at `scale`, clamped to
/// `[1, intrinsic]`.
fn target_dim(css: f32, scale: f32, intrinsic: u32) -> u32 {
    if !css.is_finite() || css <= 0.0 {
        return 1;
    }
    let scaled = (css * scale).ceil();
    if !scaled.is_finite() || scaled >= intrinsic as f32 {
        intrinsic
    } else if scaled <= 1.0 {
        1
    } else {
        (scaled as u32).clamp(1, intrinsic)
    }
}

/// Device-pixel dimension for rasterizing a resolution-independent vector
/// picture (`css` CSS pixels at `scale`), clamped to `[1, MAX_VECTOR_DIM]`.
fn target_vector_dim(css: f32, scale: f32) -> u32 {
    if !css.is_finite() || css <= 0.0 {
        return 1;
    }
    let scaled = (css * scale).ceil();
    if !scaled.is_finite() || scaled >= MAX_VECTOR_DIM as f32 {
        MAX_VECTOR_DIM
    } else if scaled <= 1.0 {
        1
    } else {
        (scaled as u32).clamp(1, MAX_VECTOR_DIM)
    }
}

/// Builds a bitmap of `copies_x` by `copies_y` copies of `source` laid side by
/// side, returning `None` if arithmetic overflows or allocation fails.
fn make_tile_image(source: &Image, copies_x: u32, copies_y: u32) -> Option<Image> {
    let w = usize::try_from(source.width()).ok()?;
    let h = usize::try_from(source.height()).ok()?;
    let row_bytes = w.checked_mul(4)?;
    let expected = row_bytes.checked_mul(h)?;
    let pixels = source.to_rgba().ok()?;
    if pixels.len() != expected {
        return None;
    }
    let tile_w = w.checked_mul(usize::try_from(copies_x).ok()?)?;
    let tile_h = h.checked_mul(usize::try_from(copies_y).ok()?)?;
    let total = tile_w.checked_mul(tile_h)?.checked_mul(4)?;
    let mut tile = Vec::new();
    tile.try_reserve_exact(total).ok()?;
    for y in 0..tile_h {
        let row_y = y % h;
        let row = &pixels[row_y * row_bytes..(row_y + 1) * row_bytes];
        for _ in 0..copies_x {
            tile.extend_from_slice(row);
        }
    }
    Image::from_rgba(
        u32::try_from(tile_w).ok()?,
        u32::try_from(tile_h).ok()?,
        &tile,
    )
    .ok()
}
