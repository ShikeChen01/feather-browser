//! `String`, `Number`, `Boolean`, `Symbol`, `Math`, `JSON` and `Reflect`:
//! the parts the language tests and their harness use. The full library is
//! stage 1b.

use super::{define_tag, iter_result, wrapped};
use crate::heap::shape::{ATTR_CONFIGURABLE, ATTR_DEFAULT, ATTR_HIDDEN};
use crate::heap::{Kind, PropKey, WELL_KNOWN_SYMBOLS, WellKnown};
use crate::numconv;
use crate::value::{ObjRef, StrRef, Value};
use crate::vm::convert::Hint;
use crate::vm::native::{Args, NativeSpec};
use crate::vm::object::Descriptor;
use crate::vm::{Cx, Intrinsic, JsResult};

// ===== String =====

static STRING: NativeSpec = NativeSpec::constructor("String", 1, string_construct);
static STRING_STATICS: &[NativeSpec] = &[NativeSpec::function("fromCharCode", 1, from_char_code)];
static STRING_PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("charAt", 1, char_at),
    NativeSpec::function("charCodeAt", 1, char_code_at),
    NativeSpec::function("concat", 1, string_concat),
    NativeSpec::function("indexOf", 1, string_index_of),
    NativeSpec::function("lastIndexOf", 1, string_last_index_of),
    NativeSpec::function("slice", 2, string_slice),
    NativeSpec::function("substring", 2, substring),
    NativeSpec::function("toLowerCase", 0, to_lower_case),
    NativeSpec::function("toString", 0, string_value_of),
    NativeSpec::function("toUpperCase", 0, to_upper_case),
    NativeSpec::function("trim", 0, trim),
    NativeSpec::function("valueOf", 0, string_value_of),
];
static STRING_ITERATOR: NativeSpec = NativeSpec::function("[Symbol.iterator]", 0, string_iterator);
static STRING_ITERATOR_NEXT: &[NativeSpec] =
    &[NativeSpec::function("next", 0, string_iterator_next)];

pub(super) fn create_string(cx: &mut Cx<'_>) {
    let object_proto = cx.intrinsic(Intrinsic::ObjectPrototype);
    let empty = cx.string("");
    let proto = cx.new_wrapper(Kind::StringObj, Value::object(object_proto), empty);
    cx.set_intrinsic(Intrinsic::StringPrototype, proto);
    let constructor = cx.make_constructor(&STRING, proto);
    cx.set_intrinsic(Intrinsic::String, constructor);
    cx.define_functions(constructor, STRING_STATICS);
    cx.define_functions(proto, STRING_PROTOTYPE);
    cx.define_function(proto, WellKnown::Iterator.key(), &STRING_ITERATOR);
}

pub(super) fn init_string_iterator(cx: &mut Cx<'_>, proto: ObjRef) {
    cx.define_functions(proto, STRING_ITERATOR_NEXT);
    define_tag(cx, proto, "String Iterator");
}

/// The description of a symbol as `Symbol(description)`.
fn symbol_descriptive_string(cx: &mut Cx<'_>, symbol: Value) -> Value {
    let mut units: Vec<u16> = "Symbol(".encode_utf16().collect();
    if let Some(sym) = symbol.as_symbol()
        && let Some(d) = cx.agent.heap.symbol_description(sym).as_string()
    {
        units.extend(cx.string_units(d));
    }
    units.push(u16::from(b')'));
    cx.string_from_units(&units)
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
fn this_units(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<(StrRef, Vec<u16>)> {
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

/// Maps a string through a per-character case conversion with the full
/// (unconditional) mappings of the standard library.
fn convert_case(units: &[u16], upper: bool) -> Vec<u16> {
    let mut out = Vec::with_capacity(units.len());
    let mut buffer = [0u16; 2];
    for decoded in char::decode_utf16(units.iter().copied()) {
        match decoded {
            Ok(c) => {
                if upper {
                    for mapped in c.to_uppercase() {
                        out.extend_from_slice(mapped.encode_utf16(&mut buffer));
                    }
                } else if c == '\u{3A3}' {
                    // Final sigma is context dependent; the standard
                    // library maps it unconditionally.
                    out.push(0x3C3);
                } else {
                    for mapped in c.to_lowercase() {
                        out.extend_from_slice(mapped.encode_utf16(&mut buffer));
                    }
                }
            }
            Err(error) => out.push(error.unpaired_surrogate()),
        }
    }
    out
}

fn to_lower_case(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, units) = this_units(cx, this, "toLowerCase")?;
    let mut lowered = convert_case(&units, false);
    // 22.1.3.28: a sigma at the end of a word is the final form.
    for index in 0..units.len() {
        if units[index] == 0x3A3 && is_final_sigma(&units, index) {
            // Positions agree as long as nothing before it changed length,
            // which holds for the BMP letters around a sigma.
            if let Some(slot) = lowered.get_mut(index)
                && *slot == 0x3C3
            {
                *slot = 0x3C2;
            }
        }
    }
    Ok(cx.string_from_units(&lowered))
}

fn is_cased(c: char) -> bool {
    c.is_lowercase() || c.is_uppercase() || ('\u{1C5}'..='\u{1CB}').contains(&c)
}

fn is_case_ignorable(c: char) -> bool {
    matches!(c, '\'' | '.' | ':' | '^' | '`' | '\u{A8}' | '\u{AD}' | '\u{AF}' | '\u{B4}' | '\u{B7}' | '\u{B8}' | '\u{2019}')
        || ('\u{300}'..='\u{36F}').contains(&c)
        || ('\u{2B0}'..='\u{2FF}').contains(&c)
}

fn is_final_sigma(units: &[u16], index: usize) -> bool {
    let before: Vec<char> = char::decode_utf16(units[..index].iter().copied())
        .map(|r| r.unwrap_or('\u{FFFD}'))
        .collect();
    let after: Vec<char> = char::decode_utf16(units[index + 1..].iter().copied())
        .map(|r| r.unwrap_or('\u{FFFD}'))
        .collect();
    let preceded = before
        .iter()
        .rev()
        .find(|c| !is_case_ignorable(**c))
        .is_some_and(|c| is_cased(*c));
    let followed = after
        .iter()
        .find(|c| !is_case_ignorable(**c))
        .is_some_and(|c| is_cased(*c));
    preceded && !followed
}

fn to_upper_case(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, units) = this_units(cx, this, "toUpperCase")?;
    Ok(cx.string_from_units(&convert_case(&units, true)))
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
    cx.agent
        .heap
        .set_slot(iterator, 1, Value::int(end as i32));
    let value = cx.string_from_units(&units[position..end]);
    Ok(iter_result(cx, value, false))
}

// ===== Number =====

static NUMBER: NativeSpec = NativeSpec::constructor("Number", 1, number_construct);
static NUMBER_STATICS: &[NativeSpec] = &[
    NativeSpec::function("isFinite", 1, number_is_finite),
    NativeSpec::function("isInteger", 1, number_is_integer),
    NativeSpec::function("isNaN", 1, number_is_nan),
    NativeSpec::function("isSafeInteger", 1, number_is_safe_integer),
];
static NUMBER_PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("toExponential", 1, to_exponential),
    NativeSpec::function("toFixed", 1, to_fixed),
    NativeSpec::function("toLocaleString", 0, number_to_locale_string),
    NativeSpec::function("toPrecision", 1, to_precision),
    NativeSpec::function("toString", 1, number_to_string),
    NativeSpec::function("valueOf", 0, number_value_of),
];

pub(super) fn create_number(cx: &mut Cx<'_>) {
    let object_proto = cx.intrinsic(Intrinsic::ObjectPrototype);
    let proto = cx.new_wrapper(Kind::NumberObj, Value::object(object_proto), Value::int(0));
    cx.set_intrinsic(Intrinsic::NumberPrototype, proto);
    let constructor = cx.make_constructor(&NUMBER, proto);
    cx.set_intrinsic(Intrinsic::Number, constructor);
    cx.define_functions(constructor, NUMBER_STATICS);
    cx.define_functions(proto, NUMBER_PROTOTYPE);
    let constants = [
        ("EPSILON", f64::EPSILON),
        ("MAX_SAFE_INTEGER", 9_007_199_254_740_991.0),
        ("MAX_VALUE", f64::MAX),
        ("MIN_SAFE_INTEGER", -9_007_199_254_740_991.0),
        ("MIN_VALUE", 5e-324),
        ("NaN", f64::NAN),
        ("NEGATIVE_INFINITY", f64::NEG_INFINITY),
        ("POSITIVE_INFINITY", f64::INFINITY),
    ];
    for (name, value) in constants {
        cx.define_value(constructor, name, Value::number(value), 0);
    }
    // The same function objects as the globals.
    let parse_float = cx.intrinsic(Intrinsic::ParseFloat);
    cx.define_value(constructor, "parseFloat", Value::object(parse_float), ATTR_HIDDEN);
    let parse_int = cx.intrinsic(Intrinsic::ParseInt);
    cx.define_value(constructor, "parseInt", Value::object(parse_int), ATTR_HIDDEN);
}

fn number_construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let value = if args.is_empty() {
        Value::int(0)
    } else {
        cx.to_numeric(args.get(cx, 0))?
    };
    if !args.is_construct() {
        return Ok(value);
    }
    let proto = cx.prototype_from_constructor(args.new_target, Intrinsic::NumberPrototype)?;
    Ok(Value::object(cx.new_wrapper(
        Kind::NumberObj,
        Value::object(proto),
        value,
    )))
}

fn this_number_value(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<f64> {
    if let Some(n) = this.as_number() {
        return Ok(n);
    }
    match wrapped(cx, this, Kind::NumberObj).and_then(|v| v.as_number()) {
        Some(n) => Ok(n),
        None => Err(cx.type_error(&format!(
            "Number.prototype.{method} requires that 'this' be a Number"
        ))),
    }
}

fn number_value_of(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    Ok(Value::number(this_number_value(cx, this, "valueOf")?))
}

fn number_to_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let n = this_number_value(cx, this, "toString")?;
    let radix = args.get(cx, 0);
    let radix = if radix.is_undefined() {
        10.0
    } else {
        cx.to_integer_or_infinity(radix)?
    };
    if !(2.0..=36.0).contains(&radix) {
        return Err(cx.range_error("toString() radix must be between 2 and 36"));
    }
    if radix == 10.0 {
        return Ok(cx.number_to_string(n));
    }
    let text = numconv::number_to_string_radix(n, radix as u32);
    Ok(cx.string(&text))
}

fn number_to_locale_string(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let n = this_number_value(cx, this, "toLocaleString")?;
    Ok(cx.number_to_string(n))
}

fn to_fixed(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let n = this_number_value(cx, this, "toFixed")?;
    let digits = cx.to_integer_or_infinity(args.get(cx, 0))?;
    if !digits.is_finite() || !(0.0..=100.0).contains(&digits) {
        return Err(cx.range_error("toFixed() digits argument must be between 0 and 100"));
    }
    if !n.is_finite() || n.abs() >= 1e21 {
        return Ok(cx.number_to_string(n));
    }
    let text = numconv::to_fixed(n, digits as u32);
    Ok(cx.string(&text))
}

fn to_exponential(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let n = this_number_value(cx, this, "toExponential")?;
    let argument = args.get(cx, 0);
    let digits = cx.to_integer_or_infinity(argument)?;
    if !n.is_finite() {
        return Ok(cx.number_to_string(n));
    }
    if !digits.is_finite() || !(0.0..=100.0).contains(&digits) {
        return Err(cx.range_error("toExponential() argument must be between 0 and 100"));
    }
    let digits = if argument.is_undefined() {
        None
    } else {
        Some(digits as u32)
    };
    let text = numconv::to_exponential(n, digits);
    Ok(cx.string(&text))
}

fn to_precision(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let n = this_number_value(cx, this, "toPrecision")?;
    let argument = args.get(cx, 0);
    if argument.is_undefined() {
        return Ok(cx.number_to_string(n));
    }
    let precision = cx.to_integer_or_infinity(argument)?;
    if !n.is_finite() {
        return Ok(cx.number_to_string(n));
    }
    if !precision.is_finite() || !(1.0..=100.0).contains(&precision) {
        return Err(cx.range_error("toPrecision() argument must be between 1 and 100"));
    }
    let text = numconv::to_precision(n, precision as u32);
    Ok(cx.string(&text))
}

fn number_is_finite(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    Ok(Value::boolean(
        args.get(cx, 0).as_number().is_some_and(f64::is_finite),
    ))
}

fn number_is_nan(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    Ok(Value::boolean(
        args.get(cx, 0).as_number().is_some_and(f64::is_nan),
    ))
}

fn number_is_integer(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    Ok(Value::boolean(
        args.get(cx, 0)
            .as_number()
            .is_some_and(|n| n.is_finite() && n.trunc() == n),
    ))
}

fn number_is_safe_integer(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    Ok(Value::boolean(args.get(cx, 0).as_number().is_some_and(
        |n| n.is_finite() && n.trunc() == n && n.abs() <= 9_007_199_254_740_991.0,
    )))
}

// ===== Boolean =====

static BOOLEAN: NativeSpec = NativeSpec::constructor("Boolean", 1, boolean_construct);
static BOOLEAN_PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("toString", 0, boolean_to_string),
    NativeSpec::function("valueOf", 0, boolean_value_of),
];

pub(super) fn create_boolean(cx: &mut Cx<'_>) {
    let object_proto = cx.intrinsic(Intrinsic::ObjectPrototype);
    let proto = cx.new_wrapper(Kind::BooleanObj, Value::object(object_proto), Value::FALSE);
    cx.set_intrinsic(Intrinsic::BooleanPrototype, proto);
    let constructor = cx.make_constructor(&BOOLEAN, proto);
    cx.set_intrinsic(Intrinsic::Boolean, constructor);
    cx.define_functions(proto, BOOLEAN_PROTOTYPE);
}

fn boolean_construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let value = Value::boolean(cx.to_boolean(args.get(cx, 0)));
    if !args.is_construct() {
        return Ok(value);
    }
    let proto = cx.prototype_from_constructor(args.new_target, Intrinsic::BooleanPrototype)?;
    Ok(Value::object(cx.new_wrapper(
        Kind::BooleanObj,
        Value::object(proto),
        value,
    )))
}

fn this_boolean_value(cx: &mut Cx<'_>, this: Value) -> JsResult<bool> {
    if let Some(b) = this.as_boolean() {
        return Ok(b);
    }
    match wrapped(cx, this, Kind::BooleanObj).and_then(|v| v.as_boolean()) {
        Some(b) => Ok(b),
        None => Err(cx.type_error("Boolean.prototype method requires that 'this' be a Boolean")),
    }
}

fn boolean_to_string(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let b = this_boolean_value(cx, this)?;
    Ok(cx.string(if b { "true" } else { "false" }))
}

fn boolean_value_of(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    Ok(Value::boolean(this_boolean_value(cx, this)?))
}

// ===== Symbol =====

static SYMBOL: NativeSpec = NativeSpec::constructor("Symbol", 0, symbol_construct);
static SYMBOL_STATICS: &[NativeSpec] = &[
    NativeSpec::function("for", 1, symbol_for),
    NativeSpec::function("keyFor", 1, symbol_key_for),
];
static SYMBOL_PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("toString", 0, symbol_to_string),
    NativeSpec::function("valueOf", 0, symbol_value_of),
];
static SYMBOL_DESCRIPTION: NativeSpec = NativeSpec::function("description", 0, symbol_description);
static SYMBOL_TO_PRIMITIVE: NativeSpec =
    NativeSpec::function("[Symbol.toPrimitive]", 1, symbol_value_of);

pub(super) fn create_symbol(cx: &mut Cx<'_>) {
    let proto = cx.new_object();
    cx.set_intrinsic(Intrinsic::SymbolPrototype, proto);
    let constructor = cx.make_constructor(&SYMBOL, proto);
    cx.set_intrinsic(Intrinsic::Symbol, constructor);
    cx.define_functions(constructor, SYMBOL_STATICS);
    for (which, description) in WELL_KNOWN_SYMBOLS {
        let name = description.strip_prefix("Symbol.").unwrap_or(description);
        cx.define_value(constructor, name, Value::symbol(which.symbol()), 0);
    }
    cx.define_functions(proto, SYMBOL_PROTOTYPE);
    let description = cx.key("description");
    cx.define_accessor(proto, description, Some(&SYMBOL_DESCRIPTION), None);
    let to_primitive = cx.native_function(&SYMBOL_TO_PRIMITIVE);
    cx.define_direct(
        proto,
        WellKnown::ToPrimitive.key(),
        Value::object(to_primitive),
        ATTR_CONFIGURABLE,
    );
    define_tag(cx, proto, "Symbol");
}

fn symbol_construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if args.is_construct() {
        return Err(cx.type_error("Symbol is not a constructor"));
    }
    let description = args.get(cx, 0);
    let description = if description.is_undefined() {
        Value::UNDEFINED
    } else {
        Value::string(cx.to_string(description)?)
    };
    Ok(Value::symbol(cx.agent.heap.alloc_symbol(description)))
}

fn symbol_for(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let key = Value::string(cx.to_string(args.get(cx, 0))?);
    for index in 0..cx.agent.symbol_registry.len() {
        let (existing, symbol) = cx.agent.symbol_registry[index];
        if cx.strict_equals(existing, key) {
            return Ok(symbol);
        }
    }
    let symbol = Value::symbol(cx.agent.heap.alloc_symbol(key));
    cx.agent.symbol_registry.push((key, symbol));
    Ok(symbol)
}

fn symbol_key_for(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let symbol = args.get(cx, 0);
    if symbol.as_symbol().is_none() {
        return Err(cx.type_error("Symbol.keyFor requires a symbol"));
    }
    for &(key, registered) in &cx.agent.symbol_registry {
        if registered == symbol {
            return Ok(key);
        }
    }
    Ok(Value::UNDEFINED)
}

fn this_symbol_value(cx: &mut Cx<'_>, this: Value) -> JsResult<Value> {
    if this.as_symbol().is_some() {
        return Ok(this);
    }
    match wrapped(cx, this, Kind::SymbolObj) {
        Some(value) if value.as_symbol().is_some() => Ok(value),
        _ => Err(cx.type_error("Symbol.prototype method requires that 'this' be a Symbol")),
    }
}

fn symbol_to_string(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let symbol = this_symbol_value(cx, this)?;
    Ok(symbol_descriptive_string(cx, symbol))
}

fn symbol_value_of(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    this_symbol_value(cx, this)
}

fn symbol_description(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let symbol = this_symbol_value(cx, this)?;
    Ok(match symbol.as_symbol() {
        Some(sym) => cx.agent.heap.symbol_description(sym),
        None => Value::UNDEFINED,
    })
}

// ===== Math =====

macro_rules! math_unary {
    ($($name:ident => $body:expr;)*) => {
        $(
            fn $name(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
                let x = cx.to_number(args.get(cx, 0))?;
                let f: fn(f64) -> f64 = $body;
                Ok(Value::number(f(x)))
            }
        )*
    };
}

math_unary! {
    math_abs => f64::abs;
    math_acos => f64::acos;
    math_asin => f64::asin;
    math_atan => f64::atan;
    math_ceil => f64::ceil;
    math_cos => f64::cos;
    math_exp => f64::exp;
    math_floor => f64::floor;
    math_log => f64::ln;
    math_log2 => f64::log2;
    math_log10 => f64::log10;
    math_sin => f64::sin;
    math_sqrt => f64::sqrt;
    math_tan => f64::tan;
    math_trunc => f64::trunc;
    math_cbrt => f64::cbrt;
    math_sign => |x| if x.is_nan() || x == 0.0 { x } else { x.signum() };
    math_round => |x| {
        // Halfway cases go towards positive infinity; -0 for (-0.5, -0].
        if !x.is_finite() || x.trunc() == x {
            x
        } else if x < 0.0 && x >= -0.5 {
            -0.0
        } else {
            (x + 0.5).floor()
        }
    };
    math_fround => |x| f64::from(x as f32);
}

fn math_atan2(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let y = cx.to_number(args.get(cx, 0))?;
    let x = cx.to_number(args.get(cx, 1))?;
    Ok(Value::number(y.atan2(x)))
}

fn math_pow(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let x = cx.to_number(args.get(cx, 0))?;
    let y = cx.to_number(args.get(cx, 1))?;
    let result = if y.is_nan() || (x.abs() == 1.0 && y.is_infinite()) {
        f64::NAN
    } else {
        x.powf(y)
    };
    Ok(Value::number(result))
}

fn math_min_max(cx: &mut Cx<'_>, args: Args, max: bool) -> JsResult<Value> {
    let mut numbers = Vec::with_capacity(args.len());
    for index in 0..args.len() {
        numbers.push(cx.to_number(args.get(cx, index))?);
    }
    let mut result = if max { f64::NEG_INFINITY } else { f64::INFINITY };
    for n in numbers {
        if n.is_nan() {
            return Ok(Value::NAN);
        }
        let better = if max {
            n > result || (n == 0.0 && result == 0.0 && n.is_sign_positive())
        } else {
            n < result || (n == 0.0 && result == 0.0 && n.is_sign_negative())
        };
        if better {
            result = n;
        }
    }
    Ok(Value::number(result))
}

fn math_max(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    math_min_max(cx, args, true)
}

fn math_min(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    math_min_max(cx, args, false)
}

fn math_random(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    // xorshift64*, seeded from the heap's state: good enough for scripts,
    // not for secrets.
    let mut state = cx.agent.random_state;
    if state == 0 {
        state = 0x9E37_79B9_7F4A_7C15 ^ (cx.agent.heap.bytes() as u64).wrapping_add(1);
    }
    state ^= state >> 12;
    state ^= state << 25;
    state ^= state >> 27;
    cx.agent.random_state = state;
    let bits = state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11;
    Ok(Value::number(bits as f64 / (1u64 << 53) as f64))
}

static MATH: &[NativeSpec] = &[
    NativeSpec::function("abs", 1, math_abs),
    NativeSpec::function("acos", 1, math_acos),
    NativeSpec::function("asin", 1, math_asin),
    NativeSpec::function("atan", 1, math_atan),
    NativeSpec::function("atan2", 2, math_atan2),
    NativeSpec::function("cbrt", 1, math_cbrt),
    NativeSpec::function("ceil", 1, math_ceil),
    NativeSpec::function("cos", 1, math_cos),
    NativeSpec::function("exp", 1, math_exp),
    NativeSpec::function("floor", 1, math_floor),
    NativeSpec::function("fround", 1, math_fround),
    NativeSpec::function("log", 1, math_log),
    NativeSpec::function("log10", 1, math_log10),
    NativeSpec::function("log2", 1, math_log2),
    NativeSpec::function("max", 2, math_max),
    NativeSpec::function("min", 2, math_min),
    NativeSpec::function("pow", 2, math_pow),
    NativeSpec::function("random", 0, math_random),
    NativeSpec::function("round", 1, math_round),
    NativeSpec::function("sign", 1, math_sign),
    NativeSpec::function("sin", 1, math_sin),
    NativeSpec::function("sqrt", 1, math_sqrt),
    NativeSpec::function("tan", 1, math_tan),
    NativeSpec::function("trunc", 1, math_trunc),
];

pub(super) fn create_math(cx: &mut Cx<'_>) {
    let math = cx.new_object();
    cx.set_intrinsic(Intrinsic::Math, math);
    let constants = [
        ("E", std::f64::consts::E),
        ("LN10", std::f64::consts::LN_10),
        ("LN2", std::f64::consts::LN_2),
        ("LOG10E", std::f64::consts::LOG10_E),
        ("LOG2E", std::f64::consts::LOG2_E),
        ("PI", std::f64::consts::PI),
        ("SQRT1_2", std::f64::consts::FRAC_1_SQRT_2),
        ("SQRT2", std::f64::consts::SQRT_2),
    ];
    for (name, value) in constants {
        cx.define_value(math, name, Value::number(value), 0);
    }
    cx.define_functions(math, MATH);
    define_tag(cx, math, "Math");
}

// ===== JSON =====

static JSON: &[NativeSpec] = &[NativeSpec::function("stringify", 3, json_stringify)];

pub(super) fn create_json(cx: &mut Cx<'_>) {
    let json = cx.new_object();
    cx.set_intrinsic(Intrinsic::Json, json);
    cx.define_functions(json, JSON);
    define_tag(cx, json, "JSON");
}

struct Stringify {
    replacer: Value,
    /// Property names to include, when the replacer is an array.
    allow: Option<Vec<PropKey>>,
    gap: Vec<u16>,
    indent: Vec<u16>,
    stack: Vec<ObjRef>,
    out: Vec<u16>,
}

/// 25.5.2.3 QuoteJSONString.
fn quote_json(units: &[u16], out: &mut Vec<u16>) {
    out.push(u16::from(b'"'));
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        let escape = match unit {
            0x08 => Some('b'),
            0x09 => Some('t'),
            0x0A => Some('n'),
            0x0C => Some('f'),
            0x0D => Some('r'),
            0x22 => Some('"'),
            0x5C => Some('\\'),
            _ => None,
        };
        if let Some(c) = escape {
            out.push(u16::from(b'\\'));
            out.push(c as u16);
        } else if unit < 0x20 || is_lone_surrogate(units, index) {
            out.extend(format!("\\u{unit:04x}").encode_utf16());
        } else {
            out.push(unit);
            if (0xD800..0xDC00).contains(&unit) {
                // A valid pair: copy the low half as well.
                index += 1;
                out.push(units[index]);
            }
        }
        index += 1;
    }
    out.push(u16::from(b'"'));
}

fn is_lone_surrogate(units: &[u16], index: usize) -> bool {
    let unit = units[index];
    if (0xD800..0xDC00).contains(&unit) {
        return !units
            .get(index + 1)
            .is_some_and(|next| (0xDC00..0xE000).contains(next));
    }
    (0xDC00..0xE000).contains(&unit)
}

/// 25.5.2.2 SerializeJSONProperty. False: the value is not serialisable
/// (undefined, a function, a symbol) and nothing was written.
fn serialize_property(
    cx: &mut Cx<'_>,
    state: &mut Stringify,
    holder: ObjRef,
    key: PropKey,
) -> JsResult<bool> {
    cx.tick()?;
    cx.check_stack()?;
    let mark = cx.roots_mark();
    let mut value = cx.get_of(holder, key)?;
    cx.root(value);
    if value.is_object() {
        let to_json_key = PropKey::Key(cx.agent.names.to_json);
        let to_json = cx.get_v(value, to_json_key)?;
        if cx.is_callable(to_json) {
            let key_string = cx.key_string(key);
            value = cx.call(to_json, value, &[key_string])?;
            cx.root(value);
        }
    }
    if !state.replacer.is_undefined() {
        let key_string = cx.key_string(key);
        value = cx.call(state.replacer, Value::object(holder), &[key_string, value])?;
        cx.root(value);
    }
    if let Some(kind) = cx.kind_of(value) {
        match kind {
            Kind::NumberObj => value = Value::number(cx.to_number(value)?),
            Kind::StringObj => value = Value::string(cx.to_string(value)?),
            Kind::BooleanObj => value = cx.agent.heap.slot(value.as_object().unwrap_or(holder), 0),
            _ => {}
        }
        cx.root(value);
    }
    let written = if value.is_null() {
        state.out.extend("null".encode_utf16());
        true
    } else if let Some(b) = value.as_boolean() {
        state
            .out
            .extend(if b { "true" } else { "false" }.encode_utf16());
        true
    } else if let Some(s) = value.as_string() {
        let units = cx.string_units(s);
        quote_json(&units, &mut state.out);
        true
    } else if let Some(n) = value.as_number() {
        if n.is_finite() {
            state.out.extend(crate::number_to_string(n).encode_utf16());
        } else {
            state.out.extend("null".encode_utf16());
        }
        true
    } else if let Some(object) = value.as_object() {
        if cx.is_callable(value) {
            false
        } else {
            if cx.is_array(value) {
                serialize_array(cx, state, object)?;
            } else {
                serialize_object(cx, state, object)?;
            }
            true
        }
    } else {
        false
    };
    if state.out.len() > cx.agent.limits.max_string_length as usize {
        return Err(cx.range_error("Invalid string length"));
    }
    cx.reset_roots(mark);
    Ok(written)
}

fn enter_structure(cx: &mut Cx<'_>, state: &mut Stringify, object: ObjRef) -> JsResult<Vec<u16>> {
    if state.stack.contains(&object) {
        return Err(cx.type_error("Converting circular structure to JSON"));
    }
    if state.stack.len() >= 2000 {
        return Err(cx.range_error("Maximum call stack size exceeded"));
    }
    state.stack.push(object);
    let stepback = state.indent.clone();
    state.indent.extend_from_slice(&state.gap);
    Ok(stepback)
}

fn newline(state: &mut Stringify) {
    if !state.gap.is_empty() {
        state.out.push(u16::from(b'\n'));
        let indent = state.indent.clone();
        state.out.extend(indent);
    }
}

/// 25.5.2.5 SerializeJSONObject.
fn serialize_object(cx: &mut Cx<'_>, state: &mut Stringify, object: ObjRef) -> JsResult<()> {
    let stepback = enter_structure(cx, state, object)?;
    let keys = match &state.allow {
        Some(list) => list.clone(),
        None => {
            let mut keys = Vec::new();
            for key in cx.own_keys(object)? {
                let is_symbol = matches!(key, PropKey::Key(k) if k.is_symbol());
                if !is_symbol
                    && cx
                        .get_own_property(object, key)
                        .is_some_and(|p| p.enumerable())
                {
                    keys.push(key);
                }
            }
            keys
        }
    };
    state.out.push(u16::from(b'{'));
    let mut any = false;
    for key in keys {
        let rewind = state.out.len();
        if any {
            state.out.push(u16::from(b','));
        }
        newline(state);
        let name = cx.key_string(key);
        if let Some(s) = name.as_string() {
            let units = cx.string_units(s);
            quote_json(&units, &mut state.out);
        }
        state.out.push(u16::from(b':'));
        if !state.gap.is_empty() {
            state.out.push(u16::from(b' '));
        }
        if serialize_property(cx, state, object, key)? {
            any = true;
        } else {
            state.out.truncate(rewind);
        }
    }
    state.stack.pop();
    state.indent = stepback;
    if any {
        newline(state);
    }
    state.out.push(u16::from(b'}'));
    Ok(())
}

/// 25.5.2.6 SerializeJSONArray.
fn serialize_array(cx: &mut Cx<'_>, state: &mut Stringify, array: ObjRef) -> JsResult<()> {
    let stepback = enter_structure(cx, state, array)?;
    let length = cx.length_of(array)?;
    state.out.push(u16::from(b'['));
    for index in 0..length {
        if index > 0 {
            state.out.push(u16::from(b','));
        }
        newline(state);
        let key = cx.index_key(index);
        if !serialize_property(cx, state, array, key)? {
            state.out.extend("null".encode_utf16());
        }
    }
    state.stack.pop();
    state.indent = stepback;
    if length > 0 {
        newline(state);
    }
    state.out.push(u16::from(b']'));
    Ok(())
}

/// 25.5.2 JSON.stringify ( value [ , replacer [ , space ] ] ).
fn json_stringify(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let value = args.get(cx, 0);
    let replacer = args.get(cx, 1);
    let mut state = Stringify {
        replacer: Value::UNDEFINED,
        allow: None,
        gap: Vec::new(),
        indent: Vec::new(),
        stack: Vec::new(),
        out: Vec::new(),
    };
    if cx.is_callable(replacer) {
        state.replacer = replacer;
    } else if let Some(list) = replacer.as_object()
        && cx.is_array(replacer)
    {
        let mut allow: Vec<PropKey> = Vec::new();
        let length = cx.length_of(list)?;
        for index in 0..length {
            cx.tick()?;
            let key = cx.index_key(index);
            let item = cx.get_of(list, key)?;
            let name = if item.is_string() || item.is_number() {
                Some(item)
            } else {
                match cx.kind_of(item) {
                    Some(Kind::StringObj | Kind::NumberObj) => Some(item),
                    _ => None,
                }
            };
            if let Some(name) = name {
                let s = cx.to_string(name)?;
                // Rooted: the key must outlive the calls to come.
                cx.root(Value::string(s));
                let key = cx.agent.heap.string_key(s);
                let rooted = cx.key_value(key);
                cx.root(rooted);
                if !allow.contains(&key) {
                    allow.push(key);
                }
            }
        }
        state.allow = Some(allow);
    }
    let mut space = args.get(cx, 2);
    match cx.kind_of(space) {
        Some(Kind::NumberObj) => space = Value::number(cx.to_number(space)?),
        Some(Kind::StringObj) => space = Value::string(cx.to_string(space)?),
        _ => {}
    }
    if space.is_number() {
        let count = cx.to_integer_or_infinity(space)?.clamp(0.0, 10.0) as usize;
        state.gap = vec![u16::from(b' '); count];
    } else if let Some(s) = space.as_string() {
        let units = cx.string_units(s);
        state.gap = units[..units.len().min(10)].to_vec();
    }
    let wrapper = cx.new_object();
    cx.root(Value::object(wrapper));
    let empty = PropKey::Key(cx.agent.names.empty);
    cx.define_direct(wrapper, empty, value, ATTR_DEFAULT);
    if !serialize_property(cx, &mut state, wrapper, empty)? {
        return Ok(Value::UNDEFINED);
    }
    Ok(cx.string_from_units(&state.out))
}

// ===== Reflect =====

static REFLECT: &[NativeSpec] = &[
    NativeSpec::function("apply", 3, reflect_apply),
    NativeSpec::function("construct", 2, reflect_construct),
    NativeSpec::function("defineProperty", 3, reflect_define_property),
    NativeSpec::function("deleteProperty", 2, reflect_delete_property),
    NativeSpec::function("get", 2, reflect_get),
    NativeSpec::function("getOwnPropertyDescriptor", 2, reflect_get_own_property_descriptor),
    NativeSpec::function("getPrototypeOf", 1, reflect_get_prototype_of),
    NativeSpec::function("has", 2, reflect_has),
    NativeSpec::function("isExtensible", 1, reflect_is_extensible),
    NativeSpec::function("ownKeys", 1, reflect_own_keys),
    NativeSpec::function("preventExtensions", 1, reflect_prevent_extensions),
    NativeSpec::function("set", 3, reflect_set),
    NativeSpec::function("setPrototypeOf", 2, reflect_set_prototype_of),
];

pub(super) fn create_reflect(cx: &mut Cx<'_>) {
    let reflect = cx.new_object();
    cx.set_intrinsic(Intrinsic::Reflect, reflect);
    cx.define_functions(reflect, REFLECT);
    define_tag(cx, reflect, "Reflect");
}

fn target(cx: &mut Cx<'_>, args: Args) -> JsResult<ObjRef> {
    match args.get(cx, 0).as_object() {
        Some(object) => Ok(object),
        None => Err(cx.type_error("Reflect method called on non-object")),
    }
}

fn reflect_apply(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let function = args.get(cx, 0);
    if !cx.is_callable(function) {
        return Err(cx.type_error("Reflect.apply target is not callable"));
    }
    let list = cx.list_from_array_like(args.get(cx, 2))?;
    cx.call(function, args.get(cx, 1), &list)
}

fn reflect_construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let function = args.get(cx, 0);
    if !cx.is_constructor(function) {
        return Err(cx.type_error("Reflect.construct target is not a constructor"));
    }
    let new_target = if args.len() > 2 {
        args.get(cx, 2)
    } else {
        function
    };
    if !cx.is_constructor(new_target) {
        return Err(cx.type_error("Reflect.construct newTarget is not a constructor"));
    }
    let list = cx.list_from_array_like(args.get(cx, 1))?;
    cx.construct(function, &list, new_target)
}

fn reflect_define_property(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = target(cx, args)?;
    let key = cx.to_property_key(args.get(cx, 1))?;
    let rooted = cx.key_value(key);
    cx.root(rooted);
    let desc = super::object::to_property_descriptor(cx, args.get(cx, 2))?;
    Ok(Value::boolean(cx.define_own_property(object, key, &desc)?))
}

fn reflect_delete_property(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = target(cx, args)?;
    let key = cx.to_property_key(args.get(cx, 1))?;
    Ok(Value::boolean(cx.delete(object, key)?))
}

fn reflect_get(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = target(cx, args)?;
    let key = cx.to_property_key(args.get(cx, 1))?;
    let receiver = if args.len() > 2 {
        args.get(cx, 2)
    } else {
        args.get(cx, 0)
    };
    cx.get(object, key, receiver)
}

fn reflect_get_own_property_descriptor(
    cx: &mut Cx<'_>,
    _this: Value,
    args: Args,
) -> JsResult<Value> {
    let object = target(cx, args)?;
    let key = cx.to_property_key(args.get(cx, 1))?;
    let prop = cx.get_own_property(object, key);
    Ok(super::object::from_property_descriptor(cx, prop))
}

fn reflect_get_prototype_of(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = target(cx, args)?;
    cx.get_prototype_of(object)
}

fn reflect_has(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = target(cx, args)?;
    let key = cx.to_property_key(args.get(cx, 1))?;
    Ok(Value::boolean(cx.has_property(object, key)?))
}

fn reflect_is_extensible(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = target(cx, args)?;
    Ok(Value::boolean(cx.is_extensible(object)?))
}

fn reflect_own_keys(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = target(cx, args)?;
    let mut values = Vec::new();
    for key in cx.own_keys(object)? {
        let is_symbol = matches!(key, PropKey::Key(k) if k.is_symbol());
        values.push(if is_symbol {
            cx.key_value(key)
        } else {
            cx.key_string(key)
        });
    }
    Ok(Value::object(cx.array_from(&values)))
}

fn reflect_prevent_extensions(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = target(cx, args)?;
    Ok(Value::boolean(cx.prevent_extensions(object)?))
}

fn reflect_set(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = target(cx, args)?;
    let key = cx.to_property_key(args.get(cx, 1))?;
    let receiver = if args.len() > 3 {
        args.get(cx, 3)
    } else {
        args.get(cx, 0)
    };
    Ok(Value::boolean(cx.set(
        object,
        key,
        args.get(cx, 2),
        receiver,
    )?))
}

fn reflect_set_prototype_of(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = target(cx, args)?;
    let proto = args.get(cx, 1);
    if !proto.is_object() && !proto.is_null() {
        return Err(cx.type_error("Object prototype may only be an Object or null"));
    }
    Ok(Value::boolean(cx.set_prototype_of(object, proto)?))
}

// Kept so that the conversions used above stay exercised from here.
#[allow(dead_code)]
fn to_primitive_default(cx: &mut Cx<'_>, value: Value) -> JsResult<Value> {
    cx.to_primitive(value, Hint::Default)
}

#[allow(dead_code)]
fn descriptor_of(value: Value) -> Descriptor {
    Descriptor::data(value, ATTR_DEFAULT)
}
