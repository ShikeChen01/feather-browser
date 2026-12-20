//! A PNG encoder for `toDataURL` and `toBlob`: 8-bit RGBA, no interlace,
//! each row filtered with the `Sub` or `Up` filter (whichever leaves the
//! smaller sum), compressed with this file's own DEFLATE (fixed Huffman
//! codes, LZ77 matches found through a hash of three bytes, bounded
//! search). No third-party code; nothing is allocated beyond the output
//! and two rows.

use crate::CanvasError;

/// The PNG file of `width` by `height` straight-alpha RGBA pixels
/// (`rgba.len() == width * height * 4`).
pub fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, CanvasError> {
    let row = (width as usize)
        .checked_mul(4)
        .ok_or(CanvasError::TooLarge)?;
    let expected = row
        .checked_mul(height as usize)
        .ok_or(CanvasError::TooLarge)?;
    if width == 0 || height == 0 || rgba.len() != expected {
        return Err(CanvasError::InvalidDataLength);
    }
    // The filtered scanlines, each with its filter byte.
    let mut raw = Vec::new();
    raw.try_reserve_exact(expected + height as usize)
        .map_err(|_| CanvasError::OutOfMemory)?;
    let mut sub = vec![0u8; row];
    let mut up = vec![0u8; row];
    for y in 0..height as usize {
        let line = &rgba[y * row..(y + 1) * row];
        let prev = if y > 0 { Some(&rgba[(y - 1) * row..y * row]) } else { None };
        let mut sub_cost = 0u64;
        let mut up_cost = 0u64;
        for i in 0..row {
            let left = if i >= 4 { line[i - 4] } else { 0 };
            let above = prev.map_or(0, |p| p[i]);
            sub[i] = line[i].wrapping_sub(left);
            up[i] = line[i].wrapping_sub(above);
            sub_cost += u64::from((sub[i] as i8).unsigned_abs());
            up_cost += u64::from((up[i] as i8).unsigned_abs());
        }
        if up_cost < sub_cost {
            raw.push(2);
            raw.extend_from_slice(&up);
        } else {
            raw.push(1);
            raw.extend_from_slice(&sub);
        }
    }
    let compressed = zlib(&raw)?;

    let mut out = Vec::new();
    out.try_reserve_exact(compressed.len() + 64)
        .map_err(|_| CanvasError::OutOfMemory)?;
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &compressed);
    chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn adler32(bytes: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in bytes.chunks(5552) {
        for &x in chunk {
            a += u32::from(x);
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

struct Bits {
    out: Vec<u8>,
    acc: u64,
    count: u32,
}

impl Bits {
    /// `n` bits of `value`, least significant first.
    fn put(&mut self, value: u32, n: u32) {
        self.acc |= u64::from(value) << self.count;
        self.count += n;
        while self.count >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.count -= 8;
        }
    }

    /// A Huffman code of `n` bits, most significant first.
    fn code(&mut self, code: u32, n: u32) {
        let mut reversed = 0u32;
        for i in 0..n {
            reversed |= ((code >> i) & 1) << (n - 1 - i);
        }
        self.put(reversed, n);
    }

    fn finish(mut self) -> Vec<u8> {
        if self.count > 0 {
            self.out.push(self.acc as u8);
        }
        self.out
    }
}

/// The fixed literal/length code of RFC 1951 3.2.6.
fn literal(bits: &mut Bits, symbol: u32) {
    match symbol {
        0..=143 => bits.code(0x30 + symbol, 8),
        144..=255 => bits.code(0x190 + symbol - 144, 9),
        256..=279 => bits.code(symbol - 256, 7),
        _ => bits.code(0xC0 + symbol - 280, 8),
    }
}

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
    131, 163, 195, 227, 258,
];
const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

fn emit_match(bits: &mut Bits, length: usize, distance: usize) {
    let li = LENGTH_BASE
        .iter()
        .rposition(|&base| usize::from(base) <= length)
        .unwrap_or(0);
    literal(bits, 257 + li as u32);
    let extra = u32::from(LENGTH_EXTRA[li]);
    if extra > 0 {
        bits.put((length - usize::from(LENGTH_BASE[li])) as u32, extra);
    }
    let di = DIST_BASE
        .iter()
        .rposition(|&base| usize::from(base) <= distance)
        .unwrap_or(0);
    bits.code(di as u32, 5);
    let extra = u32::from(DIST_EXTRA[di]);
    if extra > 0 {
        bits.put((distance - usize::from(DIST_BASE[di])) as u32, extra);
    }
}

const WINDOW: usize = 32 * 1024;
const HASH_BITS: u32 = 15;
const MAX_CHAIN: usize = 32;

/// Compresses `data` into a standard RFC 1950 zlib stream (DEFLATE with fixed
/// Huffman codes and Adler-32 trailer), suitable for PNG `IDAT` chunks and PDF
/// `/Filter /FlateDecode` streams.
pub fn zlib_compress(data: &[u8]) -> Result<Vec<u8>, CanvasError> {
    zlib(data)
}

/// A zlib stream of `data`: one final DEFLATE block with the fixed codes.
fn zlib(data: &[u8]) -> Result<Vec<u8>, CanvasError> {
    let mut bits = Bits {
        out: Vec::new(),
        acc: 0,
        count: 0,
    };
    bits.out
        .try_reserve(data.len() / 2 + 64)
        .map_err(|_| CanvasError::OutOfMemory)?;
    bits.out.extend_from_slice(&[0x78, 0x01]);
    bits.put(1, 1); // final block
    bits.put(1, 2); // fixed Huffman codes
    let mut head = vec![u32::MAX; 1 << HASH_BITS];
    let mut prev = vec![u32::MAX; WINDOW];
    let hash = |i: usize| -> usize {
        let v = u32::from(data[i]) | (u32::from(data[i + 1]) << 8) | (u32::from(data[i + 2]) << 16);
        (v.wrapping_mul(0x9E37_79B1) >> (32 - HASH_BITS)) as usize
    };
    let insert = |i: usize, head: &mut Vec<u32>, prev: &mut Vec<u32>| {
        if i + 2 < data.len() {
            let h = hash(i);
            prev[i % WINDOW] = head[h];
            head[h] = i as u32;
        }
    };
    let mut i = 0usize;
    while i < data.len() {
        let mut best_len = 0usize;
        let mut best_dist = 0usize;
        if i + 2 < data.len() {
            let mut candidate = head[hash(i)];
            let mut chain = 0;
            let max_len = (data.len() - i).min(258);
            while candidate != u32::MAX && chain < MAX_CHAIN {
                let c = candidate as usize;
                if c >= i || i - c > WINDOW {
                    break;
                }
                let mut len = 0;
                while len < max_len && data[c + len] == data[i + len] {
                    len += 1;
                }
                if len > best_len {
                    best_len = len;
                    best_dist = i - c;
                    if len == max_len {
                        break;
                    }
                }
                let next = prev[c % WINDOW];
                if next != u32::MAX && next as usize >= c {
                    break;
                }
                candidate = next;
                chain += 1;
            }
        }
        if best_len >= 3 {
            emit_match(&mut bits, best_len, best_dist);
            for k in i..i + best_len {
                insert(k, &mut head, &mut prev);
            }
            i += best_len;
        } else {
            literal(&mut bits, u32::from(data[i]));
            insert(i, &mut head, &mut prev);
            i += 1;
        }
    }
    literal(&mut bits, 256);
    let mut out = bits.finish();
    out.extend_from_slice(&adler32(data).to_be_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small inflater for the fixed-code blocks `zlib` writes, to check
    /// the round trip.
    fn inflate_fixed(z: &[u8]) -> Vec<u8> {
        let data = &z[2..z.len() - 4];
        let mut pos = 0usize;
        let bit = |pos: &mut usize| -> u32 {
            let b = (data[*pos / 8] >> (*pos % 8)) & 1;
            *pos += 1;
            u32::from(b)
        };
        let bits = |pos: &mut usize, n: u32| -> u32 {
            let mut v = 0;
            for i in 0..n {
                v |= bit(pos) << i;
            }
            v
        };
        assert_eq!(bits(&mut pos, 3), 0b011);
        let mut out: Vec<u8> = Vec::new();
        loop {
            // Read a fixed literal/length code.
            let mut code = 0u32;
            let mut len = 0;
            let symbol = loop {
                code = (code << 1) | bit(&mut pos);
                len += 1;
                match len {
                    7 if code <= 0x17 => break code + 256,
                    8 if (0x30..=0xBF).contains(&code) => break code - 0x30,
                    8 if (0xC0..=0xC7).contains(&code) => break code - 0xC0 + 280,
                    9 if (0x190..=0x1FF).contains(&code) => break code - 0x190 + 144,
                    _ => {}
                }
            };
            if symbol < 256 {
                out.push(symbol as u8);
            } else if symbol == 256 {
                break;
            } else {
                let li = (symbol - 257) as usize;
                let length = usize::from(LENGTH_BASE[li]) + bits(&mut pos, u32::from(LENGTH_EXTRA[li])) as usize;
                let mut d = 0;
                for _ in 0..5 {
                    d = (d << 1) | bit(&mut pos);
                }
                let di = d as usize;
                let dist = usize::from(DIST_BASE[di]) + bits(&mut pos, u32::from(DIST_EXTRA[di])) as usize;
                let start = out.len() - dist;
                for k in 0..length {
                    out.push(out[start + k]);
                }
            }
        }
        out
    }

    #[test]
    fn deflate_round_trips() {
        let mut data = Vec::new();
        for i in 0..20_000u32 {
            data.push((i % 7) as u8);
            if i % 13 == 0 {
                data.push((i * 31 % 251) as u8);
            }
        }
        let z = zlib(&data).unwrap();
        assert!(z.len() < data.len() / 4);
        assert_eq!(inflate_fixed(&z), data);
        assert_eq!(u32::from_be_bytes(z[z.len() - 4..].try_into().unwrap()), adler32(&data));
    }

    #[test]
    fn png_has_its_chunks() {
        let rgba = [255u8, 0, 0, 255].repeat(6);
        let png = encode_png(3, 2, &rgba).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 3);
        assert!(png.ends_with(&[0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82]));
        assert!(encode_png(0, 2, &[]).is_err());
        assert!(encode_png(3, 2, &rgba[..20]).is_err());
    }
}
