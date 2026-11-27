//! The function properties of the global object (19.2 and Annex B.2.1).

use crate::numconv;
use crate::value::Value;
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};

static EVAL: NativeSpec = NativeSpec::function("eval", 1, eval);
static IS_NAN: NativeSpec = NativeSpec::function("isNaN", 1, is_nan);
static IS_FINITE: NativeSpec = NativeSpec::function("isFinite", 1, is_finite);
static PARSE_INT: NativeSpec = NativeSpec::function("parseInt", 2, parse_int);
static PARSE_FLOAT: NativeSpec = NativeSpec::function("parseFloat", 1, parse_float);
static DECODE_URI: NativeSpec = NativeSpec::function("decodeURI", 1, decode_uri);
static DECODE_URI_COMPONENT: NativeSpec =
    NativeSpec::function("decodeURIComponent", 1, decode_uri_component);
static ENCODE_URI: NativeSpec = NativeSpec::function("encodeURI", 1, encode_uri);
static ENCODE_URI_COMPONENT: NativeSpec =
    NativeSpec::function("encodeURIComponent", 1, encode_uri_component);
static ESCAPE: NativeSpec = NativeSpec::function("escape", 1, escape);
static UNESCAPE: NativeSpec = NativeSpec::function("unescape", 1, unescape);

pub(super) fn create(cx: &mut Cx<'_>) {
    let table = [
        (Intrinsic::Eval, &EVAL),
        (Intrinsic::IsNaN, &IS_NAN),
        (Intrinsic::IsFinite, &IS_FINITE),
        (Intrinsic::ParseInt, &PARSE_INT),
        (Intrinsic::ParseFloat, &PARSE_FLOAT),
        (Intrinsic::DecodeUri, &DECODE_URI),
        (Intrinsic::DecodeUriComponent, &DECODE_URI_COMPONENT),
        (Intrinsic::EncodeUri, &ENCODE_URI),
        (Intrinsic::EncodeUriComponent, &ENCODE_URI_COMPONENT),
        (Intrinsic::Escape, &ESCAPE),
        (Intrinsic::Unescape, &UNESCAPE),
    ];
    for (id, spec) in table {
        let function = cx.native_function(spec);
        cx.set_intrinsic(id, function);
    }
}

/// 19.2.1 eval ( x ), called indirectly. (A direct call is performed by
/// the interpreter.)
fn eval(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let x = args.get(cx, 0);
    match x.as_string() {
        Some(source) => cx.indirect_eval(source),
        None => Ok(x),
    }
}

fn is_nan(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let n = cx.to_number(args.get(cx, 0))?;
    Ok(Value::boolean(n.is_nan()))
}

fn is_finite(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let n = cx.to_number(args.get(cx, 0))?;
    Ok(Value::boolean(n.is_finite()))
}

pub(super) fn parse_int(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let s = cx.to_string(args.get(cx, 0))?;
    cx.root(Value::string(s));
    let radix = cx.to_int32(args.get(cx, 1))?;
    let units = cx.string_units(s);
    Ok(Value::number(numconv::parse_int(&units, radix)))
}

pub(super) fn parse_float(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let s = cx.to_string(args.get(cx, 0))?;
    let units = cx.string_units(s);
    Ok(Value::number(numconv::parse_float(&units)))
}

// ----- URI handling (19.2.6) -----

const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";

fn hex_val(u: u16) -> Option<u8> {
    match u {
        0x30..=0x39 => Some((u - 0x30) as u8),
        0x41..=0x46 => Some((u - 0x41 + 10) as u8),
        0x61..=0x66 => Some((u - 0x61 + 10) as u8),
        _ => None,
    }
}

fn is_uri_unescaped(u: u16) -> bool {
    matches!(
        u,
        0x41..=0x5A // A-Z
            | 0x61..=0x7A // a-z
            | 0x30..=0x39 // 0-9
            | 0x2D | 0x5F | 0x2E | 0x21 | 0x7E | 0x2A | 0x27 | 0x28 | 0x29 // - _ . ! ~ * ' ( )
    )
}

fn is_uri_reserved_or_hash(u: u16) -> bool {
    matches!(
        u,
        0x3B | 0x2F | 0x3F | 0x3A | 0x40 | 0x26 | 0x3D | 0x2B | 0x24 | 0x2C | 0x23 // ; / ? : @ & = + $ , #
    )
}

fn push_pct_byte(out: &mut Vec<u16>, byte: u8) {
    out.push(u16::from(b'%'));
    out.push(u16::from(HEX_UPPER[(byte >> 4) as usize]));
    out.push(u16::from(HEX_UPPER[(byte & 0xF) as usize]));
}

/// 19.2.6.1.1 Encode ( string, extraUnescaped ).
fn uri_encode(cx: &mut Cx<'_>, args: Args, allow_reserved: bool) -> JsResult<Value> {
    let s = cx.to_string(args.get(cx, 0))?;
    let units = cx.string_units(s);
    let limit = cx.agent.limits.max_string_length as usize;
    let mut out = Vec::with_capacity(units.len());
    let mut k = 0;
    while k < units.len() {
        cx.tick()?;
        let c = units[k];
        if is_uri_unescaped(c) || (allow_reserved && is_uri_reserved_or_hash(c)) {
            out.push(c);
            k += 1;
        } else {
            let cp: u32 = if (0xDC00..=0xDFFF).contains(&c) {
                return Err(cx.uri_error("URI malformed"));
            } else if (0xD800..=0xDBFF).contains(&c) {
                k += 1;
                if k >= units.len() {
                    return Err(cx.uri_error("URI malformed"));
                }
                let lo = units[k];
                if !(0xDC00..=0xDFFF).contains(&lo) {
                    return Err(cx.uri_error("URI malformed"));
                }
                k += 1;
                0x10000 + ((u32::from(c) - 0xD800) << 10) + (u32::from(lo) - 0xDC00)
            } else {
                k += 1;
                u32::from(c)
            };
            let mut buf = [0u8; 4];
            let encoded = match char::from_u32(cp) {
                Some(ch) => ch.encode_utf8(&mut buf).as_bytes(),
                None => return Err(cx.uri_error("URI malformed")),
            };
            for &b in encoded {
                push_pct_byte(&mut out, b);
            }
        }
        if out.len() > limit {
            return Err(cx.range_error("Invalid string length"));
        }
    }
    Ok(cx.string_from_units(&out))
}

fn read_pct_byte(units: &[u16], at: usize) -> Option<u8> {
    if at + 2 >= units.len() || units[at] != u16::from(b'%') {
        return None;
    }
    let hi = hex_val(units[at + 1])?;
    let lo = hex_val(units[at + 2])?;
    Some((hi << 4) | lo)
}

/// 19.2.6.1.2 Decode ( string, preserveEscapeSet ).
fn uri_decode(cx: &mut Cx<'_>, args: Args, preserve_reserved: bool) -> JsResult<Value> {
    let s = cx.to_string(args.get(cx, 0))?;
    let units = cx.string_units(s);
    let mut out = Vec::with_capacity(units.len());
    let mut k = 0;
    while k < units.len() {
        cx.tick()?;
        let c = units[k];
        if c != u16::from(b'%') {
            out.push(c);
            k += 1;
            continue;
        }
        let start = k;
        let Some(b) = read_pct_byte(&units, k) else {
            return Err(cx.uri_error("URI malformed"));
        };
        k += 3;
        if b & 0x80 == 0 {
            let decoded = u16::from(b);
            if preserve_reserved && is_uri_reserved_or_hash(decoded) {
                out.extend_from_slice(&units[start..k]);
            } else {
                out.push(decoded);
            }
            continue;
        }
        let n = (!b).leading_zeros() as usize;
        if !(2..=4).contains(&n) {
            return Err(cx.uri_error("URI malformed"));
        }
        let mut octets = [0u8; 4];
        octets[0] = b;
        for slot in octets.iter_mut().take(n).skip(1) {
            let Some(next) = read_pct_byte(&units, k) else {
                return Err(cx.uri_error("URI malformed"));
            };
            if next & 0xC0 != 0x80 {
                return Err(cx.uri_error("URI malformed"));
            }
            *slot = next;
            k += 3;
        }
        let Ok(decoded_str) = std::str::from_utf8(&octets[..n]) else {
            return Err(cx.uri_error("URI malformed"));
        };
        let Some(ch) = decoded_str.chars().next() else {
            return Err(cx.uri_error("URI malformed"));
        };
        let mut buf = [0u16; 2];
        out.extend_from_slice(ch.encode_utf16(&mut buf));
    }
    Ok(cx.string_from_units(&out))
}

fn decode_uri(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    uri_decode(cx, args, true)
}

fn decode_uri_component(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    uri_decode(cx, args, false)
}

fn encode_uri(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    uri_encode(cx, args, true)
}

fn encode_uri_component(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    uri_encode(cx, args, false)
}

// ----- Annex B.2.1 escape / unescape -----

/// B.2.1.1 escape ( string ).
fn escape(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let s = cx.to_string(args.get(cx, 0))?;
    let units = cx.string_units(s);
    let limit = cx.agent.limits.max_string_length as usize;
    let mut out = Vec::with_capacity(units.len());
    for &u in &units {
        cx.tick()?;
        if matches!(
            u,
            0x41..=0x5A | 0x61..=0x7A | 0x30..=0x39
                | 0x40 | 0x2A | 0x5F | 0x2B | 0x2D | 0x2E | 0x2F // @ * _ + - . /
        ) {
            out.push(u);
        } else if u < 256 {
            push_pct_byte(&mut out, u as u8);
        } else {
            out.push(u16::from(b'%'));
            out.push(u16::from(b'u'));
            out.push(u16::from(HEX_UPPER[((u >> 12) & 0xF) as usize]));
            out.push(u16::from(HEX_UPPER[((u >> 8) & 0xF) as usize]));
            out.push(u16::from(HEX_UPPER[((u >> 4) & 0xF) as usize]));
            out.push(u16::from(HEX_UPPER[(u & 0xF) as usize]));
        }
        if out.len() > limit {
            return Err(cx.range_error("Invalid string length"));
        }
    }
    Ok(cx.string_from_units(&out))
}

/// B.2.1.2 unescape ( string ).
fn unescape(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let s = cx.to_string(args.get(cx, 0))?;
    let units = cx.string_units(s);
    let mut out = Vec::with_capacity(units.len());
    let mut k = 0;
    while k < units.len() {
        cx.tick()?;
        let c = units[k];
        if c == u16::from(b'%') {
            if k + 5 < units.len()
                && units[k + 1] == u16::from(b'u')
                && let (Some(h3), Some(h2), Some(h1), Some(h0)) = (
                    hex_val(units[k + 2]),
                    hex_val(units[k + 3]),
                    hex_val(units[k + 4]),
                    hex_val(units[k + 5]),
                )
            {
                let v = (u16::from(h3) << 12)
                    | (u16::from(h2) << 8)
                    | (u16::from(h1) << 4)
                    | u16::from(h0);
                out.push(v);
                k += 6;
                continue;
            }
            if k + 2 < units.len()
                && let (Some(hi), Some(lo)) = (hex_val(units[k + 1]), hex_val(units[k + 2]))
            {
                out.push(u16::from((hi << 4) | lo));
                k += 3;
                continue;
            }
        }
        out.push(c);
        k += 1;
    }
    Ok(cx.string_from_units(&out))
}
