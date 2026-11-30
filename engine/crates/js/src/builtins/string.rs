//! `String`, `String.prototype` and the string iterator (22.1 and Annex B.2.2).

use super::{define_tag, is_regexp, iter_result, primitives::symbol_descriptive_string, wrapped};
use crate::heap::shape::ATTR_HIDDEN;
use crate::heap::{Kind, WellKnown};
use crate::numconv;
use crate::unicode_norm::{self, NormForm};
use crate::value::{ObjRef, StrRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};

static STRING: NativeSpec = NativeSpec::constructor("String", 1, string_construct);
static STRING_STATICS: &[NativeSpec] = &[
    NativeSpec::function("fromCharCode", 1, from_char_code),
    NativeSpec::function("fromCodePoint", 1, from_code_point),
    NativeSpec::function("raw", 1, string_raw),
];
static STRING_PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("anchor", 1, html_anchor),
    NativeSpec::function("at", 1, string_at),
    NativeSpec::function("big", 0, html_big),
    NativeSpec::function("blink", 0, html_blink),
    NativeSpec::function("bold", 0, html_bold),
    NativeSpec::function("charAt", 1, char_at),
    NativeSpec::function("charCodeAt", 1, char_code_at),
    NativeSpec::function("codePointAt", 1, code_point_at),
    NativeSpec::function("concat", 1, string_concat),
    NativeSpec::function("endsWith", 1, ends_with),
    NativeSpec::function("fixed", 0, html_fixed),
    NativeSpec::function("fontcolor", 1, html_fontcolor),
    NativeSpec::function("fontsize", 1, html_fontsize),
    NativeSpec::function("includes", 1, string_includes),
    NativeSpec::function("indexOf", 1, string_index_of),
    NativeSpec::function("isWellFormed", 0, is_well_formed),
    NativeSpec::function("italics", 0, html_italics),
    NativeSpec::function("lastIndexOf", 1, string_last_index_of),
    NativeSpec::function("link", 1, html_link),
    NativeSpec::function("localeCompare", 1, locale_compare),
    NativeSpec::function("match", 1, string_match),
    NativeSpec::function("matchAll", 1, string_match_all),
    NativeSpec::function("normalize", 0, normalize),
    NativeSpec::function("padEnd", 1, pad_end),
    NativeSpec::function("padStart", 1, pad_start),
    NativeSpec::function("repeat", 1, repeat),
    NativeSpec::function("replace", 2, string_replace),
    NativeSpec::function("replaceAll", 2, string_replace_all),
    NativeSpec::function("search", 1, string_search),
    NativeSpec::function("slice", 2, string_slice),
    NativeSpec::function("small", 0, html_small),
    NativeSpec::function("split", 2, string_split),
    NativeSpec::function("startsWith", 1, starts_with),
    NativeSpec::function("strike", 0, html_strike),
    NativeSpec::function("sub", 0, html_sub),
    NativeSpec::function("substr", 2, substr),
    NativeSpec::function("substring", 2, substring),
    NativeSpec::function("sup", 0, html_sup),
    NativeSpec::function("toLocaleLowerCase", 0, to_locale_lower_case),
    NativeSpec::function("toLocaleUpperCase", 0, to_locale_upper_case),
    NativeSpec::function("toLowerCase", 0, to_lower_case),
    NativeSpec::function("toString", 0, string_value_of),
    NativeSpec::function("toUpperCase", 0, to_upper_case),
    NativeSpec::function("toWellFormed", 0, to_well_formed),
    NativeSpec::function("trim", 0, trim),
    NativeSpec::function("valueOf", 0, string_value_of),
];
static TRIM_START: NativeSpec = NativeSpec::function("trimStart", 0, trim_start);
static TRIM_END: NativeSpec = NativeSpec::function("trimEnd", 0, trim_end);
static STRING_ITERATOR: NativeSpec = NativeSpec::function("[Symbol.iterator]", 0, string_iterator);
static STRING_ITERATOR_NEXT: &[NativeSpec] =
    &[NativeSpec::function("next", 0, string_iterator_next)];

pub(super) fn create(cx: &mut Cx<'_>) {
    let object_proto = cx.intrinsic(Intrinsic::ObjectPrototype);
    let empty = cx.string("");
    let proto = cx.new_wrapper(Kind::StringObj, Value::object(object_proto), empty);
    cx.set_intrinsic(Intrinsic::StringPrototype, proto);
    let constructor = cx.make_constructor(&STRING, proto);
    cx.set_intrinsic(Intrinsic::String, constructor);
    cx.define_functions(constructor, STRING_STATICS);
    cx.define_functions(proto, STRING_PROTOTYPE);
    // B.2.2.15 / B.2.2.16: trimLeft === trimStart, trimRight === trimEnd.
    let trim_start_fn = cx.native_function(&TRIM_START);
    cx.define_value(proto, "trimStart", Value::object(trim_start_fn), ATTR_HIDDEN);
    cx.define_value(proto, "trimLeft", Value::object(trim_start_fn), ATTR_HIDDEN);
    let trim_end_fn = cx.native_function(&TRIM_END);
    cx.define_value(proto, "trimEnd", Value::object(trim_end_fn), ATTR_HIDDEN);
    cx.define_value(proto, "trimRight", Value::object(trim_end_fn), ATTR_HIDDEN);
    cx.define_function(proto, WellKnown::Iterator.key(), &STRING_ITERATOR);
}

pub(super) fn init_iterator(cx: &mut Cx<'_>, proto: ObjRef) {
    cx.define_functions(proto, STRING_ITERATOR_NEXT);
    define_tag(cx, proto, "String Iterator");
}

fn string_construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let value = if args.is_empty() {
        cx.string("")
    } else {
        let argument = args.get(cx, 0);
        if !args.is_construct() && argument.as_symbol().is_some() {
            return Ok(symbol_descriptive_string(cx, argument));
        }
        Value::string(cx.to_string(argument)?)
    };
    if !args.is_construct() {
        return Ok(value);
    }
    cx.root(value);
    let proto = cx.prototype_from_constructor(args.new_target, Intrinsic::StringPrototype)?;
    Ok(Value::object(cx.new_wrapper(
        Kind::StringObj,
        Value::object(proto),
        value,
    )))
}

fn from_char_code(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let mut units = Vec::with_capacity(args.len());
    for index in 0..args.len() {
        let n = cx.to_number(args.get(cx, index))?;
        units.push(crate::value::to_uint32(n) as u16);
    }
    Ok(cx.string_from_units(&units))
}

/// 22.1.2.2 String.fromCodePoint ( ...codePoints ).
fn from_code_point(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let mut units = Vec::with_capacity(args.len());
    for index in 0..args.len() {
        let next = cx.to_number(args.get(cx, index))?;
        if !next.is_finite() || next.trunc() != next || !(0.0..=1_114_111.0).contains(&next) {
            return Err(cx.range_error("Invalid code point"));
        }
        let cp = next as u32;
        if cp <= 0xFFFF {
            units.push(cp as u16);
        } else {
            let v = cp - 0x10000;
            units.push((0xD800 + (v >> 10)) as u16);
            units.push((0xDC00 + (v & 0x3FF)) as u16);
        }
    }
    Ok(cx.string_from_units(&units))
}

/// 22.1.2.4 String.raw ( template, ...substitutions ).
fn string_raw(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let number_of_substitutions = args.len().saturating_sub(1);
    let cooked = cx.to_object(args.get(cx, 0))?;
    cx.root(Value::object(cooked));
    let raw_key = cx.key("raw");
    let raw_val = cx.get_of(cooked, raw_key)?;
    let raw = cx.to_object(raw_val)?;
    cx.root(Value::object(raw));
    let literal_segments = cx.length_of(raw)?;
    if literal_segments == 0 {
        return Ok(cx.string(""));
    }
    let limit = cx.agent.limits.max_string_length as usize;
    let mut out: Vec<u16> = Vec::new();
    let mut next_index = 0u64;
    loop {
        cx.tick()?;
        let key = cx.index_key(next_index);
        let seg_val = cx.get_of(raw, key)?;
        let seg = cx.to_string(seg_val)?;
        out.extend(cx.string_units(seg));
        if out.len() > limit {
            return Err(cx.range_error("Invalid string length"));
        }
        if next_index + 1 == literal_segments {
            return Ok(cx.string_from_units(&out));
        }
        if (next_index as usize) < number_of_substitutions {
            let sub = cx.to_string(args.get(cx, next_index as usize + 1))?;
            out.extend(cx.string_units(sub));
            if out.len() > limit {
                return Err(cx.range_error("Invalid string length"));
            }
        }
        next_index += 1;
    }
}

/// thisStringValue (22.1.3).
fn this_string_value(cx: &mut Cx<'_>, this: Value) -> JsResult<Value> {
    if this.is_string() {
        return Ok(this);
    }
    match wrapped(cx, this, Kind::StringObj) {
        Some(value) => Ok(value),
        None => Err(cx.type_error("String.prototype.valueOf requires that 'this' be a String")),
    }
}

fn string_value_of(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    this_string_value(cx, this)
}

/// `ToString(RequireObjectCoercible(this))` as code units.
pub(super) fn this_units(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<(StrRef, Vec<u16>)> {
    if this.is_nullish() {
        return Err(cx.type_error(&format!(
            "String.prototype.{method} called on null or undefined"
        )));
    }
    let s = cx.to_string(this)?;
    cx.root(Value::string(s));
    let units = cx.string_units(s);
    Ok((s, units))
}

/// 22.1.3.1 String.prototype.at ( index ).
fn string_at(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (_, units) = this_units(cx, this, "at")?;
    let len = units.len() as f64;
    let relative = cx.to_integer_or_infinity(args.get(cx, 0))?;
    let k = if relative >= 0.0 {
        relative
    } else {
        len + relative
    };
    if k < 0.0 || k >= len {
        return Ok(Value::UNDEFINED);
    }
    let idx = k as usize;
    Ok(cx.string_from_units(&units[idx..=idx]))
}

fn char_at(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (_, units) = this_units(cx, this, "charAt")?;
    let position = cx.to_integer_or_infinity(args.get(cx, 0))?;
    if position < 0.0 || position >= units.len() as f64 {
        return Ok(cx.string(""));
    }
    Ok(cx.string_from_units(&units[position as usize..=position as usize]))
}

fn char_code_at(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (_, units) = this_units(cx, this, "charCodeAt")?;
    let position = cx.to_integer_or_infinity(args.get(cx, 0))?;
    if position < 0.0 || position >= units.len() as f64 {
        return Ok(Value::NAN);
    }
    Ok(Value::int(i32::from(units[position as usize])))
}

/// 22.1.3.3 String.prototype.codePointAt ( pos ).
fn code_point_at(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (_, units) = this_units(cx, this, "codePointAt")?;
    let position = cx.to_integer_or_infinity(args.get(cx, 0))?;
    if position < 0.0 || position >= units.len() as f64 {
        return Ok(Value::UNDEFINED);
    }
    let idx = position as usize;
    let first = units[idx];
    if (0xD800..0xDC00).contains(&first)
        && let Some(&second) = units.get(idx + 1)
        && (0xDC00..0xE000).contains(&second)
    {
        let cp = 0x10000 + ((u32::from(first) - 0xD800) << 10) + (u32::from(second) - 0xDC00);
        return Ok(Value::int(cp as i32));
    }
    Ok(Value::int(i32::from(first)))
}

fn string_concat(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (s, _) = this_units(cx, this, "concat")?;
    let mut result = Value::string(s);
    for index in 0..args.len() {
        let next = cx.to_string(args.get(cx, index))?;
        let Some(left) = result.as_string() else {
            break;
        };
        result = cx.concat(left, next)?;
        cx.root(result);
    }
    Ok(result)
}

fn find(haystack: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return (from <= haystack.len()).then_some(from);
    }
    if needle.len() > haystack.len() {
        return None;
    }
    (from..=haystack.len() - needle.len()).find(|&at| haystack[at..at + needle.len()] == *needle)
}

/// 22.1.3.7 String.prototype.endsWith ( searchString [ , endPosition ] ).
fn ends_with(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (_, units) = this_units(cx, this, "endsWith")?;
    let search = args.get(cx, 0);
    if is_regexp(cx, search)? {
        return Err(cx.type_error("First argument to String.prototype.endsWith must not be a regular expression"));
    }
    let search_str = cx.to_string(search)?;
    cx.root(Value::string(search_str));
    let needle = cx.string_units(search_str);
    let len = units.len();
    let end_arg = args.get(cx, 1);
    let pos = if end_arg.is_undefined() {
        len as f64
    } else {
        cx.to_integer_or_infinity(end_arg)?
    };
    let end = pos.clamp(0.0, len as f64) as usize;
    if needle.len() > end {
        return Ok(Value::FALSE);
    }
    let start = end - needle.len();
    Ok(Value::boolean(units[start..end] == needle[..]))
}

/// 22.1.3.8 String.prototype.includes ( searchString [ , position ] ).
fn string_includes(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (_, units) = this_units(cx, this, "includes")?;
    let search = args.get(cx, 0);
    if is_regexp(cx, search)? {
        return Err(cx.type_error("First argument to String.prototype.includes must not be a regular expression"));
    }
    let search_str = cx.to_string(search)?;
    cx.root(Value::string(search_str));
    let needle = cx.string_units(search_str);
    let pos = cx.to_integer_or_infinity(args.get(cx, 1))?;
    let start = pos.clamp(0.0, units.len() as f64) as usize;
    Ok(Value::boolean(find(&units, &needle, start).is_some()))
}

/// 22.1.3.23 String.prototype.startsWith ( searchString [ , position ] ).
fn starts_with(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (_, units) = this_units(cx, this, "startsWith")?;
    let search = args.get(cx, 0);
    if is_regexp(cx, search)? {
        return Err(cx.type_error("First argument to String.prototype.startsWith must not be a regular expression"));
    }
    let search_str = cx.to_string(search)?;
    cx.root(Value::string(search_str));
    let needle = cx.string_units(search_str);
    let pos = cx.to_integer_or_infinity(args.get(cx, 1))?;
    let start = pos.clamp(0.0, units.len() as f64) as usize;
    if start + needle.len() > units.len() {
        return Ok(Value::FALSE);
    }
    Ok(Value::boolean(units[start..start + needle.len()] == needle[..]))
}

fn string_index_of(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (_, units) = this_units(cx, this, "indexOf")?;
    let search = cx.to_string(args.get(cx, 0))?;
    cx.root(Value::string(search));
    let position = cx.to_integer_or_infinity(args.get(cx, 1))?;
    let needle = cx.string_units(search);
    let start = position.clamp(0.0, units.len() as f64) as usize;
    Ok(match find(&units, &needle, start) {
        Some(at) => Value::from_usize(at),
        None => Value::int(-1),
    })
}

fn string_last_index_of(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (_, units) = this_units(cx, this, "lastIndexOf")?;
    let search = cx.to_string(args.get(cx, 0))?;
    cx.root(Value::string(search));
    let position = cx.to_number(args.get(cx, 1))?;
    let needle = cx.string_units(search);
    let position = if position.is_nan() {
        f64::INFINITY
    } else {
        crate::value::to_integer_or_infinity(position)
    };
    if needle.len() > units.len() {
        return Ok(Value::int(-1));
    }
    let last = units.len() - needle.len();
    let start = position.clamp(0.0, last as f64) as usize;
    for at in (0..=start).rev() {
        if units[at..at + needle.len()] == needle[..] {
            return Ok(Value::from_usize(at));
        }
    }
    Ok(Value::int(-1))
}

/// 22.1.3.9 String.prototype.isWellFormed ( ).
fn is_well_formed(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, units) = this_units(cx, this, "isWellFormed")?;
    let mut i = 0;
    while i < units.len() {
        let u = units[i];
        if (0xD800..0xDC00).contains(&u) {
            if units.get(i + 1).is_some_and(|lo| (0xDC00..0xE000).contains(lo)) {
                i += 2;
                continue;
            }
            return Ok(Value::FALSE);
        } else if (0xDC00..0xE000).contains(&u) {
            return Ok(Value::FALSE);
        }
        i += 1;
    }
    Ok(Value::TRUE)
}

/// 22.1.3.30 String.prototype.toWellFormed ( ).
fn to_well_formed(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (s, units) = this_units(cx, this, "toWellFormed")?;
    let mut out = Vec::with_capacity(units.len());
    let mut changed = false;
    let mut i = 0;
    while i < units.len() {
        let u = units[i];
        if (0xD800..0xDC00).contains(&u) {
            if let Some(&lo) = units.get(i + 1)
                && (0xDC00..0xE000).contains(&lo)
            {
                out.push(u);
                out.push(lo);
                i += 2;
                continue;
            }
            out.push(0xFFFD);
            changed = true;
        } else if (0xDC00..0xE000).contains(&u) {
            out.push(0xFFFD);
            changed = true;
        } else {
            out.push(u);
        }
        i += 1;
    }
    if !changed {
        return Ok(Value::string(s));
    }
    Ok(cx.string_from_units(&out))
}

/// 22.1.3.11 String.prototype.localeCompare ( that [ , locales [ , options ] ] )
/// (ECMA-402 19.1.1: an `Intl.Collator` comparison).
fn locale_compare(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (s, a) = this_units(cx, this, "localeCompare")?;
    cx.root(Value::string(s));
    let that = cx.to_string(args.get(cx, 0))?;
    let b = cx.string_units(that);
    let locales = args.get(cx, 1);
    let options = args.get(cx, 2);
    super::intl::collator::locale_compare(cx, &a, &b, locales, options)
}

/// 22.1.3.14 String.prototype.normalize ( [ form ] ).
fn normalize(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (_, units) = this_units(cx, this, "normalize")?;
    let form_arg = args.get(cx, 0);
    let form = if form_arg.is_undefined() {
        NormForm::Nfc
    } else {
        let f = cx.to_string(form_arg)?;
        let f_str = cx.string_lossy(f);
        match f_str.as_str() {
            "NFC" => NormForm::Nfc,
            "NFD" => NormForm::Nfd,
            "NFKC" => NormForm::Nfkc,
            "NFKD" => NormForm::Nfkd,
            _ => {
                return Err(cx.range_error(
                    "The normalization form should be one of NFC, NFD, NFKC, NFKD.",
                ));
            }
        }
    };
    let out = unicode_norm::normalize_utf16(&units, form);
    Ok(cx.string_from_units(&out))
}

/// 22.1.3.15.1 StringPad ( O, maxLength, fillString, placement ).
fn string_pad(cx: &mut Cx<'_>, this: Value, args: Args, at_start: bool) -> JsResult<Value> {
    let method = if at_start { "padStart" } else { "padEnd" };
    let (s, units) = this_units(cx, this, method)?;
    let int_max_length = cx.to_length(args.get(cx, 0))?;
    let string_len = units.len() as u64;
    if int_max_length <= string_len {
        return Ok(Value::string(s));
    }
    let fill_arg = args.get(cx, 1);
    let filler: Vec<u16> = if fill_arg.is_undefined() {
        vec![0x0020]
    } else {
        let f = cx.to_string(fill_arg)?;
        cx.string_units(f)
    };
    if filler.is_empty() {
        return Ok(Value::string(s));
    }
    if int_max_length > u64::from(cx.agent.limits.max_string_length) {
        return Err(cx.range_error("Invalid string length"));
    }
    let total = int_max_length as usize;
    let fill_len = total - units.len();
    let mut out = Vec::new();
    if out.try_reserve(total.min(4096)).is_err() {
        return Err(cx.terminate(crate::Termination::OutOfMemory));
    }
    if !at_start {
        out.extend_from_slice(&units);
    }
    let mut remaining = fill_len;
    while remaining > 0 {
        cx.tick()?;
        let take = remaining.min(filler.len());
        if out.len() * 2 > cx.agent.limits.heap_bytes {
            return Err(cx.terminate(crate::Termination::OutOfMemory));
        }
        if out.try_reserve(take).is_err() {
            return Err(cx.terminate(crate::Termination::OutOfMemory));
        }
        out.extend_from_slice(&filler[..take]);
        remaining -= take;
    }
    if at_start {
        out.extend_from_slice(&units);
    }
    Ok(cx.string_from_units(&out))
}

fn pad_start(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    string_pad(cx, this, args, true)
}

fn pad_end(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    string_pad(cx, this, args, false)
}

/// 22.1.3.17 String.prototype.repeat ( count ).
fn repeat(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (_, units) = this_units(cx, this, "repeat")?;
    let n = cx.to_integer_or_infinity(args.get(cx, 0))?;
    if n < 0.0 || n == f64::INFINITY {
        return Err(cx.range_error("Invalid count value"));
    }
    if n == 0.0 || units.is_empty() {
        return Ok(cx.string(""));
    }
    let limit = cx.agent.limits.max_string_length as usize;
    if n > (limit / units.len()) as f64 {
        return Err(cx.range_error("Invalid string length"));
    }
    let count = n as usize;
    let total = count * units.len();
    let mut out = Vec::new();
    if out.try_reserve(total.min(4096)).is_err() {
        return Err(cx.terminate(crate::Termination::OutOfMemory));
    }
    for _ in 0..count {
        cx.tick()?;
        if out.len() * 2 > cx.agent.limits.heap_bytes {
            return Err(cx.terminate(crate::Termination::OutOfMemory));
        }
        if out.try_reserve(units.len()).is_err() {
            return Err(cx.terminate(crate::Termination::OutOfMemory));
        }
        out.extend_from_slice(&units);
    }
    Ok(cx.string_from_units(&out))
}

fn string_slice(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (_, units) = this_units(cx, this, "slice")?;
    let length = units.len() as u64;
    let from = cx.to_relative_index(args.get(cx, 0), length, 0)? as usize;
    let to = cx.to_relative_index(args.get(cx, 1), length, length)? as usize;
    if from >= to {
        return Ok(cx.string(""));
    }
    Ok(cx.string_from_units(&units[from..to]))
}

/// B.2.2.1 String.prototype.substr ( start, length ).
fn substr(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (_, units) = this_units(cx, this, "substr")?;
    let size = units.len() as f64;
    let mut int_start = cx.to_integer_or_infinity(args.get(cx, 0))?;
    if int_start == f64::INFINITY {
        return Ok(cx.string(""));
    } else if int_start == f64::NEG_INFINITY {
        int_start = 0.0;
    } else if int_start < 0.0 {
        int_start = (size + int_start).max(0.0);
    }
    let len_arg = args.get(cx, 1);
    let int_length = if len_arg.is_undefined() {
        size
    } else {
        cx.to_integer_or_infinity(len_arg)?
    };
    if int_start >= size || int_length <= 0.0 {
        return Ok(cx.string(""));
    }
    let int_end = (int_start + int_length).min(size);
    Ok(cx.string_from_units(&units[int_start as usize..int_end as usize]))
}

fn substring(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (_, units) = this_units(cx, this, "substring")?;
    let length = units.len() as f64;
    let start = cx.to_integer_or_infinity(args.get(cx, 0))?;
    let end = args.get(cx, 1);
    let end = if end.is_undefined() {
        length
    } else {
        cx.to_integer_or_infinity(end)?
    };
    let start = start.clamp(0.0, length) as usize;
    let end = end.clamp(0.0, length) as usize;
    let (from, to) = (start.min(end), start.max(end));
    Ok(cx.string_from_units(&units[from..to]))
}

fn decode_code_points(units: &[u16]) -> Vec<u32> {
    let mut cps = Vec::with_capacity(units.len());
    let mut i = 0;
    while i < units.len() {
        let u = units[i];
        if (0xD800..0xDC00).contains(&u)
            && let Some(&lo) = units.get(i + 1)
            && (0xDC00..0xE000).contains(&lo)
        {
            cps.push(0x10000 + ((u32::from(u) - 0xD800) << 10) + (u32::from(lo) - 0xDC00));
            i += 2;
        } else {
            cps.push(u32::from(u));
            i += 1;
        }
    }
    cps
}

fn is_final_sigma(cps: &[u32], index: usize) -> bool {
    let preceded = cps[..index]
        .iter()
        .rev()
        .find(|&&cp| !unicode_norm::is_case_ignorable(cp))
        .is_some_and(|&cp| unicode_norm::is_cased(cp));
    let followed = cps[index + 1..]
        .iter()
        .find(|&&cp| !unicode_norm::is_case_ignorable(cp))
        .is_some_and(|&cp| unicode_norm::is_cased(cp));
    preceded && !followed
}

fn to_lower_case(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, units) = this_units(cx, this, "toLowerCase")?;
    let cps = decode_code_points(&units);
    let mut out = Vec::with_capacity(units.len());
    let mut buffer = [0u16; 2];
    for (idx, &cp) in cps.iter().enumerate() {
        if cp == 0x03A3 {
            out.push(if is_final_sigma(&cps, idx) { 0x03C2 } else { 0x03C3 });
        } else if let Some(c) = char::from_u32(cp) {
            for mapped in c.to_lowercase() {
                out.extend_from_slice(mapped.encode_utf16(&mut buffer));
            }
        } else {
            out.push(cp as u16);
        }
    }
    Ok(cx.string_from_units(&out))
}

fn to_upper_case(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, units) = this_units(cx, this, "toUpperCase")?;
    let mut out = Vec::with_capacity(units.len());
    let mut buffer = [0u16; 2];
    for decoded in char::decode_utf16(units.iter().copied()) {
        match decoded {
            Ok(c) => {
                for mapped in c.to_uppercase() {
                    out.extend_from_slice(mapped.encode_utf16(&mut buffer));
                }
            }
            Err(error) => out.push(error.unpaired_surrogate()),
        }
    }
    Ok(cx.string_from_units(&out))
}

/// TransformCase (ECMA-402 19.1.2.1): the language-sensitive mappings of
/// Lithuanian, Turkish and Azeri come from ICU, the rest is Unicode's
/// default case mapping.
fn transform_case(cx: &mut Cx<'_>, this: Value, args: Args, upper: bool) -> JsResult<Value> {
    let name = if upper {
        "toLocaleUpperCase"
    } else {
        "toLocaleLowerCase"
    };
    let (s, units) = this_units(cx, this, name)?;
    cx.root(Value::string(s));
    let locales = args.get(cx, 0);
    let language = super::intl::case_language(cx, locales)?;
    if let Some(language) = language
        && let Ok(mapped) = feather_icu::intl::case_map(language, &units, upper)
    {
        return Ok(cx.string_from_units(&mapped));
    }
    if upper {
        to_upper_case(cx, Value::string(s), args)
    } else {
        to_lower_case(cx, Value::string(s), args)
    }
}

fn to_locale_lower_case(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    transform_case(cx, this, args, false)
}

fn to_locale_upper_case(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    transform_case(cx, this, args, true)
}

fn trim(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, units) = this_units(cx, this, "trim")?;
    let start = units
        .iter()
        .position(|&u| !numconv::is_js_whitespace(u))
        .unwrap_or(units.len());
    let end = units
        .iter()
        .rposition(|&u| !numconv::is_js_whitespace(u))
        .map_or(start, |at| at + 1);
    Ok(cx.string_from_units(&units[start..end]))
}

fn trim_start(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, units) = this_units(cx, this, "trimStart")?;
    let start = units
        .iter()
        .position(|&u| !numconv::is_js_whitespace(u))
        .unwrap_or(units.len());
    Ok(cx.string_from_units(&units[start..]))
}

fn trim_end(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, units) = this_units(cx, this, "trimEnd")?;
    let end = units
        .iter()
        .rposition(|&u| !numconv::is_js_whitespace(u))
        .map_or(0, |at| at + 1);
    Ok(cx.string_from_units(&units[..end]))
}

// ----- Annex B.2.2 HTML methods (CreateHTML) -----

fn create_html(
    cx: &mut Cx<'_>,
    this: Value,
    tag: &str,
    attr: Option<(&str, Value)>,
) -> JsResult<Value> {
    let (_, units) = this_units(cx, this, tag)?;
    let mut out: Vec<u16> = Vec::new();
    out.push(u16::from(b'<'));
    out.extend(tag.encode_utf16());
    if let Some((attr_name, val)) = attr {
        let attr_str = cx.to_string(val)?;
        let attr_units = cx.string_units(attr_str);
        out.push(u16::from(b' '));
        out.extend(attr_name.encode_utf16());
        out.extend("=\"".encode_utf16());
        for u in attr_units {
            if u == u16::from(b'"') {
                out.extend("&quot;".encode_utf16());
            } else {
                out.push(u);
            }
        }
        out.push(u16::from(b'"'));
    }
    out.push(u16::from(b'>'));
    out.extend_from_slice(&units);
    out.extend("</".encode_utf16());
    out.extend(tag.encode_utf16());
    out.push(u16::from(b'>'));
    Ok(cx.string_from_units(&out))
}

fn html_anchor(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    create_html(cx, this, "a", Some(("name", args.get(cx, 0))))
}
fn html_big(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    create_html(cx, this, "big", None)
}
fn html_blink(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    create_html(cx, this, "blink", None)
}
fn html_bold(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    create_html(cx, this, "b", None)
}
fn html_fixed(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    create_html(cx, this, "tt", None)
}
fn html_fontcolor(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    create_html(cx, this, "font", Some(("color", args.get(cx, 0))))
}
fn html_fontsize(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    create_html(cx, this, "font", Some(("size", args.get(cx, 0))))
}
fn html_italics(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    create_html(cx, this, "i", None)
}
fn html_link(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    create_html(cx, this, "a", Some(("href", args.get(cx, 0))))
}
fn html_small(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    create_html(cx, this, "small", None)
}
fn html_strike(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    create_html(cx, this, "strike", None)
}
fn html_sub(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    create_html(cx, this, "sub", None)
}
fn html_sup(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    create_html(cx, this, "sup", None)
}

// ----- String RegExp-protocol methods (22.1.3) -----

/// 22.1.3.12 String.prototype.match ( regexp ).
fn string_match(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    if this.is_nullish() {
        return Err(cx.type_error("String.prototype.match called on null or undefined"));
    }
    let regexp = args.get(cx, 0);
    if regexp.is_object() {
        let matcher = cx.get_method(regexp, WellKnown::Match.key())?;
        if !matcher.is_undefined() {
            return cx.call(matcher, regexp, &[this]);
        }
    }
    let s = cx.to_string(this)?;
    cx.root(Value::string(s));
    let rx = super::regexp::regexp_create(cx, regexp, Value::UNDEFINED)?;
    cx.root(rx);
    cx.invoke(rx, WellKnown::Match.key(), &[Value::string(s)])
}

/// 22.1.3.13 String.prototype.matchAll ( regexp ).
fn string_match_all(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    if this.is_nullish() {
        return Err(cx.type_error("String.prototype.matchAll called on null or undefined"));
    }
    let regexp = args.get(cx, 0);
    if regexp.is_object() {
        if is_regexp(cx, regexp)? {
            let flags_key = cx.key("flags");
            let flags = cx.get_v(regexp, flags_key)?;
            if flags.is_nullish() {
                return Err(cx.type_error("RegExp flags cannot be null or undefined"));
            }
            let f_str = cx.to_string(flags)?;
            if !cx.string_units(f_str).contains(&u16::from(b'g')) {
                return Err(cx.type_error("String.prototype.matchAll called with a non-global RegExp argument"));
            }
        }
        let matcher = cx.get_method(regexp, WellKnown::MatchAll.key())?;
        if !matcher.is_undefined() {
            return cx.call(matcher, regexp, &[this]);
        }
    }
    let s = cx.to_string(this)?;
    cx.root(Value::string(s));
    let g = cx.string("g");
    cx.root(g);
    let rx = super::regexp::regexp_create(cx, regexp, g)?;
    cx.root(rx);
    cx.invoke(rx, WellKnown::MatchAll.key(), &[Value::string(s)])
}

/// 22.1.3.18 String.prototype.replace ( searchValue, replaceValue ).
fn string_replace(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    if this.is_nullish() {
        return Err(cx.type_error("String.prototype.replace called on null or undefined"));
    }
    let search_value = args.get(cx, 0);
    let replace_value = args.get(cx, 1);
    if search_value.is_object() {
        let replacer = cx.get_method(search_value, WellKnown::Replace.key())?;
        if !replacer.is_undefined() {
            return cx.call(replacer, search_value, &[this, replace_value]);
        }
    }
    let s = cx.to_string(this)?;
    cx.root(Value::string(s));
    let search_str = cx.to_string(search_value)?;
    cx.root(Value::string(search_str));
    let functional = cx.is_callable(replace_value);
    let template_units = if functional {
        Vec::new()
    } else {
        let r = cx.to_string(replace_value)?;
        cx.string_units(r)
    };
    let s_units = cx.string_units(s);
    let needle = cx.string_units(search_str);
    let Some(pos) = find(&s_units, &needle, 0) else {
        return Ok(Value::string(s));
    };
    let replacement = if functional {
        let ret = cx.call(
            replace_value,
            Value::UNDEFINED,
            &[
                Value::string(search_str),
                Value::from_usize(pos),
                Value::string(s),
            ],
        )?;
        let rs = cx.to_string(ret)?;
        cx.string_units(rs)
    } else {
        super::regexp::get_substitution(
            cx,
            &needle,
            &s_units,
            pos,
            &[],
            Value::UNDEFINED,
            &template_units,
        )?
    };
    let mut out = Vec::new();
    super::regexp::append_units(cx, &mut out, &s_units[..pos])?;
    super::regexp::append_units(cx, &mut out, &replacement)?;
    super::regexp::append_units(cx, &mut out, &s_units[pos + needle.len()..])?;
    Ok(cx.string_from_units(&out))
}

/// 22.1.3.19 String.prototype.replaceAll ( searchValue, replaceValue ).
fn string_replace_all(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    if this.is_nullish() {
        return Err(cx.type_error("String.prototype.replaceAll called on null or undefined"));
    }
    let search_value = args.get(cx, 0);
    let replace_value = args.get(cx, 1);
    if search_value.is_object() {
        if is_regexp(cx, search_value)? {
            let flags_key = cx.key("flags");
            let flags = cx.get_v(search_value, flags_key)?;
            if flags.is_nullish() {
                return Err(cx.type_error("RegExp flags cannot be null or undefined"));
            }
            let f_str = cx.to_string(flags)?;
            if !cx.string_units(f_str).contains(&u16::from(b'g')) {
                return Err(cx.type_error(
                    "String.prototype.replaceAll called with a non-global RegExp argument",
                ));
            }
        }
        let replacer = cx.get_method(search_value, WellKnown::Replace.key())?;
        if !replacer.is_undefined() {
            return cx.call(replacer, search_value, &[this, replace_value]);
        }
    }
    let s = cx.to_string(this)?;
    cx.root(Value::string(s));
    let search_str = cx.to_string(search_value)?;
    cx.root(Value::string(search_str));
    let functional = cx.is_callable(replace_value);
    let template_units = if functional {
        Vec::new()
    } else {
        let r = cx.to_string(replace_value)?;
        cx.string_units(r)
    };
    let s_units = cx.string_units(s);
    let needle = cx.string_units(search_str);
    let advance = needle.len().max(1);
    let mut positions = Vec::new();
    let mut pos = find(&s_units, &needle, 0);
    while let Some(at) = pos {
        cx.tick()?;
        positions.push(at);
        pos = find(&s_units, &needle, at + advance);
    }
    let mut out = Vec::new();
    let mut end_of_last = 0usize;
    for at in positions {
        cx.tick()?;
        let replacement = if functional {
            let ret = cx.call(
                replace_value,
                Value::UNDEFINED,
                &[
                    Value::string(search_str),
                    Value::from_usize(at),
                    Value::string(s),
                ],
            )?;
            let rs = cx.to_string(ret)?;
            cx.string_units(rs)
        } else {
            super::regexp::get_substitution(
                cx,
                &needle,
                &s_units,
                at,
                &[],
                Value::UNDEFINED,
                &template_units,
            )?
        };
        super::regexp::append_units(cx, &mut out, &s_units[end_of_last..at])?;
        super::regexp::append_units(cx, &mut out, &replacement)?;
        end_of_last = at + needle.len();
    }
    if end_of_last < s_units.len() {
        super::regexp::append_units(cx, &mut out, &s_units[end_of_last..])?;
    }
    Ok(cx.string_from_units(&out))
}

/// 22.1.3.20 String.prototype.search ( regexp ).
fn string_search(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    if this.is_nullish() {
        return Err(cx.type_error("String.prototype.search called on null or undefined"));
    }
    let regexp = args.get(cx, 0);
    if regexp.is_object() {
        let searcher = cx.get_method(regexp, WellKnown::Search.key())?;
        if !searcher.is_undefined() {
            return cx.call(searcher, regexp, &[this]);
        }
    }
    let s = cx.to_string(this)?;
    cx.root(Value::string(s));
    let rx = super::regexp::regexp_create(cx, regexp, Value::UNDEFINED)?;
    cx.root(rx);
    cx.invoke(rx, WellKnown::Search.key(), &[Value::string(s)])
}

/// 22.1.3.22 String.prototype.split ( separator, limit ).
fn string_split(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    if this.is_nullish() {
        return Err(cx.type_error("String.prototype.split called on null or undefined"));
    }
    let separator = args.get(cx, 0);
    let limit_arg = args.get(cx, 1);
    if separator.is_object() {
        let splitter = cx.get_method(separator, WellKnown::Split.key())?;
        if !splitter.is_undefined() {
            return cx.call(splitter, separator, &[this, limit_arg]);
        }
    }
    let s = cx.to_string(this)?;
    cx.root(Value::string(s));
    let lim = if limit_arg.is_undefined() {
        u32::MAX
    } else {
        cx.to_uint32(limit_arg)?
    };
    let r = cx.to_string(separator)?;
    cx.root(Value::string(r));
    if lim == 0 {
        return Ok(Value::object(cx.new_array(0)));
    }
    if separator.is_undefined() {
        return Ok(Value::object(cx.array_from(&[Value::string(s)])));
    }
    let s_units = cx.string_units(s);
    let r_units = cx.string_units(r);
    let a = cx.new_array(0);
    cx.root(Value::object(a));
    if r_units.is_empty() {
        let count = s_units.len().min(lim as usize);
        for (i, &u) in s_units[..count].iter().enumerate() {
            cx.tick()?;
            let ch = cx.string_from_units(&[u]);
            cx.create_data_property_or_throw(a, crate::heap::PropKey::Index(i as u32), ch)?;
        }
        return Ok(Value::object(a));
    }
    if s_units.is_empty() {
        cx.create_data_property_or_throw(a, crate::heap::PropKey::Index(0), Value::string(s))?;
        return Ok(Value::object(a));
    }
    let mut len_a: u32 = 0;
    let mut p = 0usize;
    while let Some(q) = find(&s_units, &r_units, p) {
        cx.tick()?;
        let t = cx.string_from_units(&s_units[p..q]);
        cx.create_data_property_or_throw(a, crate::heap::PropKey::Index(len_a), t)?;
        len_a += 1;
        if len_a == lim {
            return Ok(Value::object(a));
        }
        p = q + r_units.len();
    }
    let t = cx.string_from_units(&s_units[p..]);
    cx.create_data_property_or_throw(a, crate::heap::PropKey::Index(len_a), t)?;
    Ok(Value::object(a))
}

// ----- String iterator -----

fn string_iterator(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (s, _) = this_units(cx, this, "[Symbol.iterator]")?;
    let proto = cx.intrinsic(Intrinsic::StringIteratorPrototype);
    let iterator = cx.new_object_of(Kind::StringIterator, Value::object(proto), 3);
    let heap = &mut cx.agent.heap;
    heap.set_slot(iterator, 0, Value::string(s));
    heap.set_slot(iterator, 1, Value::int(0));
    Ok(Value::object(iterator))
}

fn string_iterator_next(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let iterator = match this.as_object() {
        Some(o) if cx.agent.heap.kind(o) == Kind::StringIterator => o,
        _ => return Err(cx.type_error("next method called on an incompatible receiver")),
    };
    let heap = &cx.agent.heap;
    let Some(s) = heap.slot(iterator, 0).as_string() else {
        return Ok(iter_result(cx, Value::UNDEFINED, true));
    };
    let position = heap.slot(iterator, 1).as_int().unwrap_or(0) as usize;
    let units = cx.string_units(s);
    if position >= units.len() {
        cx.agent.heap.set_slot(iterator, 0, Value::UNDEFINED);
        return Ok(iter_result(cx, Value::UNDEFINED, true));
    }
    let first = units[position];
    let mut end = position + 1;
    if (0xD800..0xDC00).contains(&first)
        && units.get(end).is_some_and(|u| (0xDC00..0xE000).contains(u))
    {
        end += 1;
    }
    cx.agent.heap.set_slot(iterator, 1, Value::int(end as i32));
    let value = cx.string_from_units(&units[position..end]);
    Ok(iter_result(cx, value, false))
}
