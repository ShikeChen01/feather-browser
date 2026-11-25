//! Fonts, pictures and text measurement: everything that needs a handle
//! from the drawing layer. This side stays on the caller's thread; layout
//! proper works on the plain numbers gathered here ([`FontInfo`],
//! [`ImageInfo`], advances).

use std::collections::HashMap;

use feather_gfx::{Font, FontDesc, FontLibrary, Image};
use feather_style::{ComputedStyle, FontFamily, FontStyle};

use crate::Images;
use crate::tree::{BgInfo, FontInfo, ImageInfo};

/// No picture.
pub(crate) const NO_IMAGE: u32 = u32::MAX;

/// Words longer than this many bytes are measured each time: they do not
/// repeat often enough to be worth keeping.
const MAX_CACHED_WORD: usize = 48;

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
    pub images: Vec<Image>,
    pub image_infos: Vec<ImageInfo>,
    image_ids: HashMap<String, u32>,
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
            images: Vec::new(),
            image_infos: Vec::new(),
            image_ids: HashMap::new(),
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
                let ascent = clean(metrics.ascent).round().max(0.0);
                let descent = clean(metrics.descent).round().max(0.0);
                let gap = clean(metrics.line_gap).round().max(0.0);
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
    pub(crate) fn image(&mut self, address: &str) -> u32 {
        let address = address.trim();
        if let Some(&id) = self.image_ids.get(address) {
            return id;
        }
        let id = match self.images_source.image(address) {
            Some(image) if image.width() > 0 && image.height() > 0 => {
                let id = self.images.len() as u32;
                self.image_infos.push(ImageInfo {
                    width: image.width() as f32,
                    height: image.height() as f32,
                });
                self.images.push(image.clone());
                id
            }
            _ => NO_IMAGE,
        };
        self.image_ids.insert(address.to_string(), id);
        id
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
                let tile = self.make_tile(image, copies_x, copies_y).unwrap_or(image);
                self.tiles.insert(key, tile);
                tile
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

    fn make_tile(&mut self, image: u32, copies_x: u32, copies_y: u32) -> Option<u32> {
        let source = self.images.get(image as usize)?;
        let (w, h) = (source.width() as usize, source.height() as usize);
        let pixels = source.to_rgba().ok()?;
        if pixels.len() != w * h * 4 {
            return None;
        }
        let (tile_w, tile_h) = (w * copies_x as usize, h * copies_y as usize);
        let mut tile = Vec::with_capacity(tile_w * tile_h * 4);
        for y in 0..tile_h {
            let row = &pixels[(y % h) * w * 4..(y % h + 1) * w * 4];
            for _ in 0..copies_x {
                tile.extend_from_slice(row);
            }
        }
        let made = Image::from_rgba(tile_w as u32, tile_h as u32, &tile).ok()?;
        let id = self.images.len() as u32;
        self.image_infos.push(ImageInfo {
            width: tile_w as f32,
            height: tile_h as f32,
        });
        self.images.push(made);
        Some(id)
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
