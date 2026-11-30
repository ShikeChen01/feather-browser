//! `JSON` (25.5): `parse`, `stringify`, `rawJSON`, `isRawJSON`.

use super::define_tag;
use crate::heap::shape::ATTR_DEFAULT;
use crate::heap::{Kind, PropKey};
use crate::numconv;
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};

static JSON: &[NativeSpec] = &[
    NativeSpec::function("isRawJSON", 1, json_is_raw_json),
    NativeSpec::function("parse", 2, json_parse),
    NativeSpec::function("rawJSON", 1, json_raw_json),
    NativeSpec::function("stringify", 3, json_stringify),
];

pub(super) fn create(cx: &mut Cx<'_>) {
    let json = cx.new_object();
    cx.set_intrinsic(Intrinsic::Json, json);
    cx.define_functions(json, JSON);
    define_tag(cx, json, "JSON");
}

// ===== JSON.parse (25.5.1) and JSON.rawJSON (25.5.3) =====

fn is_json_ws(u: u16) -> bool {
    matches!(u, 0x09 | 0x0A | 0x0D | 0x20)
}

/// Snapshot tree recorded during `JSON.parse` when a reviver is supplied,
/// for `json-parse-with-source` (`context.source`).
enum ParseRecord {
    Primitive {
        value: Value,
        source: Value,
    },
    Array {
        value: Value,
        elements: Vec<ParseRecord>,
    },
    Object {
        value: Value,
        /// `(key, record)` in insertion order (duplicate keys overwrite in place).
        entries: Vec<(PropKey, ParseRecord)>,
    },
}

struct JsonParser<'a> {
    units: &'a [u16],
    pos: usize,
    record: bool,
    depth: usize,
}

impl<'a> JsonParser<'a> {
    fn new(units: &'a [u16], record: bool) -> Self {
        JsonParser {
            units,
            pos: 0,
            record,
            depth: 0,
        }
    }

    fn skip_ws(&mut self) {
        while let Some(&u) = self.units.get(self.pos) {
            if is_json_ws(u) {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u16> {
        self.units.get(self.pos).copied()
    }

    fn eat_ascii(&mut self, lit: &[u8]) -> bool {
        if self.pos + lit.len() > self.units.len() {
            return false;
        }
        for (i, &b) in lit.iter().enumerate() {
            if self.units[self.pos + i] != u16::from(b) {
                return false;
            }
        }
        self.pos += lit.len();
        true
    }

    fn parse_value(&mut self, cx: &mut Cx<'_>) -> JsResult<(Value, Option<ParseRecord>)> {
        cx.tick()?;
        cx.check_stack()?;
        self.skip_ws();
        let Some(u) = self.peek() else {
            return Err(cx.syntax_error("Unexpected end of JSON input"));
        };
        match u {
            0x7B => self.parse_object(cx), // '{'
            0x5B => self.parse_array(cx),  // '['
            0x22 => self.parse_string_value(cx),
            0x74 => {
                let start = self.pos;
                if self.eat_ascii(b"true") {
                    let rec = self.prim_record(cx, Value::TRUE, start);
                    Ok((Value::TRUE, rec))
                } else {
                    Err(cx.syntax_error("Unexpected token in JSON"))
                }
            }
            0x66 => {
                let start = self.pos;
                if self.eat_ascii(b"false") {
                    let rec = self.prim_record(cx, Value::FALSE, start);
                    Ok((Value::FALSE, rec))
                } else {
                    Err(cx.syntax_error("Unexpected token in JSON"))
                }
            }
            0x6E => {
                let start = self.pos;
                if self.eat_ascii(b"null") {
                    let rec = self.prim_record(cx, Value::NULL, start);
                    Ok((Value::NULL, rec))
                } else {
                    Err(cx.syntax_error("Unexpected token in JSON"))
                }
            }
            0x2D | 0x30..=0x39 => self.parse_number(cx),
            _ => Err(cx.syntax_error("Unexpected token in JSON")),
        }
    }

    fn prim_record(&self, cx: &mut Cx<'_>, value: Value, start: usize) -> Option<ParseRecord> {
        if !self.record {
            return None;
        }
        let source = cx.string_from_units(&self.units[start..self.pos]);
        cx.root(source);
        cx.root(value);
        Some(ParseRecord::Primitive { value, source })
    }

    fn parse_string_raw(&mut self, cx: &mut Cx<'_>) -> JsResult<Vec<u16>> {
        if self.peek() != Some(u16::from(b'"')) {
            return Err(cx.syntax_error("Expected '\"' in JSON"));
        }
        self.pos += 1;
        let mut out = Vec::new();
        while let Some(&u) = self.units.get(self.pos) {
            self.pos += 1;
            if u == u16::from(b'"') {
                return Ok(out);
            }
            if u < 0x20 {
                return Err(cx.syntax_error("Bad control character in JSON string"));
            }
            if u == u16::from(b'\\') {
                let Some(&esc) = self.units.get(self.pos) else {
                    return Err(cx.syntax_error("Unterminated escape in JSON string"));
                };
                self.pos += 1;
                match esc {
                    0x22 => out.push(0x22), // "
                    0x5C => out.push(0x5C), // \
                    0x2F => out.push(0x2F), // /
                    0x62 => out.push(0x08), // b
                    0x66 => out.push(0x0C), // f
                    0x6E => out.push(0x0A), // n
                    0x72 => out.push(0x0D), // r
                    0x74 => out.push(0x09), // t
                    0x75 => {
                        if self.pos + 4 > self.units.len() {
                            return Err(cx.syntax_error("Invalid Unicode escape in JSON"));
                        }
                        let mut v = 0u16;
                        for _ in 0..4 {
                            let h = self.units[self.pos];
                            self.pos += 1;
                            let d = match h {
                                0x30..=0x39 => h - 0x30,
                                0x41..=0x46 => h - 0x41 + 10,
                                0x61..=0x66 => h - 0x61 + 10,
                                _ => {
                                    return Err(cx.syntax_error("Invalid Unicode escape in JSON"));
                                }
                            };
                            v = (v << 4) | d;
                        }
                        out.push(v);
                    }
                    _ => return Err(cx.syntax_error("Bad escaped character in JSON")),
                }
            } else {
                out.push(u);
            }
        }
        Err(cx.syntax_error("Unterminated string in JSON"))
    }

    fn parse_string_value(&mut self, cx: &mut Cx<'_>) -> JsResult<(Value, Option<ParseRecord>)> {
        let start = self.pos;
        let decoded = self.parse_string_raw(cx)?;
        let value = cx.string_from_units(&decoded);
        let rec = self.prim_record(cx, value, start);
        Ok((value, rec))
    }

    fn parse_number(&mut self, cx: &mut Cx<'_>) -> JsResult<(Value, Option<ParseRecord>)> {
        let start = self.pos;
        if self.peek() == Some(u16::from(b'-')) {
            self.pos += 1;
        }
        match self.peek() {
            Some(0x30) => {
                self.pos += 1;
            }
            Some(0x31..=0x39) => {
                self.pos += 1;
                while matches!(self.peek(), Some(0x30..=0x39)) {
                    self.pos += 1;
                }
            }
            _ => return Err(cx.syntax_error("Invalid number in JSON")),
        }
        if self.peek() == Some(u16::from(b'.')) {
            self.pos += 1;
            if !matches!(self.peek(), Some(0x30..=0x39)) {
                return Err(cx.syntax_error("Invalid fraction in JSON number"));
            }
            while matches!(self.peek(), Some(0x30..=0x39)) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(0x65 | 0x45)) {
            self.pos += 1;
            if matches!(self.peek(), Some(0x2B | 0x2D)) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(0x30..=0x39)) {
                return Err(cx.syntax_error("Invalid exponent in JSON number"));
            }
            while matches!(self.peek(), Some(0x30..=0x39)) {
                self.pos += 1;
            }
        }
        let num = numconv::string_to_number(&self.units[start..self.pos]);
        let value = Value::number(num);
        let rec = self.prim_record(cx, value, start);
        Ok((value, rec))
    }

    fn parse_array(&mut self, cx: &mut Cx<'_>) -> JsResult<(Value, Option<ParseRecord>)> {
        self.depth += 1;
        if self.depth > 2000 {
            return Err(cx.range_error("Maximum call stack size exceeded"));
        }
        self.pos += 1; // '['
        let array = cx.new_array(0);
        let array_val = Value::object(array);
        cx.root(array_val);
        let mut elem_recs = Vec::new();
        self.skip_ws();
        if self.peek() == Some(u16::from(b']')) {
            self.pos += 1;
            self.depth -= 1;
            let rec = self.record.then_some(ParseRecord::Array {
                value: array_val,
                elements: elem_recs,
            });
            return Ok((array_val, rec));
        }
        let mut index = 0u64;
        loop {
            cx.tick()?;
            let (elem, elem_rec) = self.parse_value(cx)?;
            let key = cx.index_key(index);
            cx.create_data_property_or_throw(array, key, elem)?;
            if let Some(r) = elem_rec {
                elem_recs.push(r);
            }
            index += 1;
            self.skip_ws();
            match self.peek() {
                Some(0x2C) => {
                    self.pos += 1;
                }
                Some(0x5D) => {
                    self.pos += 1;
                    break;
                }
                _ => return Err(cx.syntax_error("Expected ',' or ']' in JSON array")),
            }
        }
        self.depth -= 1;
        let rec = self.record.then_some(ParseRecord::Array {
            value: array_val,
            elements: elem_recs,
        });
        Ok((array_val, rec))
    }

    fn parse_object(&mut self, cx: &mut Cx<'_>) -> JsResult<(Value, Option<ParseRecord>)> {
        self.depth += 1;
        if self.depth > 2000 {
            return Err(cx.range_error("Maximum call stack size exceeded"));
        }
        self.pos += 1; // '{'
        let obj = cx.new_object();
        let obj_val = Value::object(obj);
        cx.root(obj_val);
        let mut entries: Vec<(PropKey, ParseRecord)> = Vec::new();
        self.skip_ws();
        if self.peek() == Some(u16::from(b'}')) {
            self.pos += 1;
            self.depth -= 1;
            let rec = self.record.then_some(ParseRecord::Object {
                value: obj_val,
                entries,
            });
            return Ok((obj_val, rec));
        }
        loop {
            cx.tick()?;
            self.skip_ws();
            let key_units = self.parse_string_raw(cx)?;
            let key_str = cx.string_from_units(&key_units);
            let key = match key_str.as_string() {
                Some(s) => cx.agent.heap.string_key(s),
                None => PropKey::Key(cx.agent.names.empty),
            };
            let key_rooted = cx.key_value(key);
            cx.root(key_rooted);
            self.skip_ws();
            if self.peek() != Some(u16::from(b':')) {
                return Err(cx.syntax_error("Expected ':' after property name in JSON"));
            }
            self.pos += 1;
            let (val, val_rec) = self.parse_value(cx)?;
            cx.create_data_property_or_throw(obj, key, val)?;
            if let Some(r) = val_rec {
                if let Some(existing) = entries.iter_mut().find(|(k, _)| *k == key) {
                    existing.1 = r;
                } else {
                    entries.push((key, r));
                }
            }
            self.skip_ws();
            match self.peek() {
                Some(0x2C) => {
                    self.pos += 1;
                }
                Some(0x7D) => {
                    self.pos += 1;
                    break;
                }
                _ => return Err(cx.syntax_error("Expected ',' or '}' in JSON object")),
            }
        }
        self.depth -= 1;
        let rec = self.record.then_some(ParseRecord::Object {
            value: obj_val,
            entries,
        });
        Ok((obj_val, rec))
    }
}

/// 25.5.1.1 InternalizeJSONProperty ( holder, name, reviver, parseNode ).
fn internalize_json_property(
    cx: &mut Cx<'_>,
    holder: ObjRef,
    key: PropKey,
    reviver: Value,
    record: Option<&ParseRecord>,
) -> JsResult<Value> {
    cx.tick()?;
    cx.check_stack()?;
    let mark = cx.roots_mark();
    let val = cx.get_of(holder, key)?;
    cx.root(val);
    let mut context_source: Option<Value> = None;
    if let Some(object) = val.as_object() {
        if cx.is_array(val)? {
            let elem_records = match record {
                Some(ParseRecord::Array { value, elements }) if cx.same_value(val, *value) => {
                    Some(elements.as_slice())
                }
                _ => None,
            };
            let len = cx.length_of(object)?;
            for i in 0..len {
                let p = cx.index_key(i);
                let elem_rec = elem_records.and_then(|es| es.get(i as usize));
                let new_elem = internalize_json_property(cx, object, p, reviver, elem_rec)?;
                if new_elem.is_undefined() {
                    cx.delete(object, p)?;
                } else {
                    cx.create_data_property(object, p, new_elem)?;
                }
            }
        } else {
            let entry_records = match record {
                Some(ParseRecord::Object { value, entries }) if cx.same_value(val, *value) => {
                    Some(entries.as_slice())
                }
                _ => None,
            };
            let mut keys = Vec::new();
            for k in cx.own_keys(object)? {
                let is_symbol = matches!(k, PropKey::Key(kk) if kk.is_symbol());
                if !is_symbol
                    && cx
                        .get_own_property(object, k)?
                        .is_some_and(|p| p.enumerable())
                {
                    let kv = cx.key_value(k);
                    cx.root(kv);
                    keys.push(k);
                }
            }
            for p in keys {
                let prop_rec =
                    entry_records.and_then(|es| es.iter().find(|(ek, _)| *ek == p).map(|(_, r)| r));
                let new_elem = internalize_json_property(cx, object, p, reviver, prop_rec)?;
                if new_elem.is_undefined() {
                    cx.delete(object, p)?;
                } else {
                    cx.create_data_property(object, p, new_elem)?;
                }
            }
        }
    } else if let Some(ParseRecord::Primitive { value, source }) = record
        && cx.same_value(val, *value)
    {
        context_source = Some(*source);
    }
    let context = cx.new_object();
    cx.root(Value::object(context));
    if let Some(src) = context_source {
        let source_key = cx.key("source");
        cx.create_data_property_or_throw(context, source_key, src)?;
    }
    let name_str = cx.key_string(key);
    let result = cx.call(
        reviver,
        Value::object(holder),
        &[name_str, val, Value::object(context)],
    )?;
    cx.reset_roots(mark);
    Ok(result)
}

/// JSON.parse of `text` without a reviver (the value of a JSON module).
pub(crate) fn parse_text(cx: &mut Cx<'_>, text: Value) -> JsResult<Value> {
    let text = cx.to_string(text)?;
    let units = cx.string_units(text);
    let mut parser = JsonParser::new(&units, false);
    let (value, _) = parser.parse_value(cx)?;
    parser.skip_ws();
    if parser.pos != units.len() {
        return Err(cx.syntax_error("Unexpected non-whitespace character after JSON"));
    }
    Ok(value)
}

/// 25.5.1 JSON.parse ( text [ , reviver ] ).
fn json_parse(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let text = cx.to_string(args.get(cx, 0))?;
    let units = cx.string_units(text);
    let reviver = args.get(cx, 1);
    let has_reviver = cx.is_callable(reviver);
    let mut parser = JsonParser::new(&units, has_reviver);
    let (unfiltered, record) = parser.parse_value(cx)?;
    parser.skip_ws();
    if parser.pos != units.len() {
        return Err(cx.syntax_error("Unexpected non-whitespace character after JSON"));
    }
    if has_reviver {
        cx.root(unfiltered);
        let root = cx.new_object();
        cx.root(Value::object(root));
        let empty = PropKey::Key(cx.agent.names.empty);
        cx.create_data_property_or_throw(root, empty, unfiltered)?;
        return internalize_json_property(cx, root, empty, reviver, record.as_ref());
    }
    Ok(unfiltered)
}

/// 25.5.3 JSON.rawJSON ( text ).
fn json_raw_json(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let text = cx.to_string(args.get(cx, 0))?;
    let json_string = Value::string(text);
    cx.root(json_string);
    let units = cx.string_units(text);
    if units.is_empty() || is_json_ws(units[0]) || is_json_ws(units[units.len() - 1]) {
        return Err(cx.syntax_error("JSON.rawJSON text cannot be empty or have outer whitespace"));
    }
    if matches!(units[0], 0x7B | 0x5B) {
        return Err(cx.syntax_error("JSON.rawJSON text cannot represent an object or array"));
    }
    let mut parser = JsonParser::new(&units, false);
    let _ = parser.parse_value(cx)?;
    if parser.pos != units.len() {
        return Err(cx.syntax_error("Invalid JSON.rawJSON text"));
    }
    let obj = cx.new_object_of(Kind::RawJson, Value::NULL, 0);
    cx.root(Value::object(obj));
    let key = cx.key("rawJSON");
    cx.create_data_property_or_throw(obj, key, json_string)?;
    super::freeze(cx, obj)?;
    Ok(Value::object(obj))
}

/// 25.5.4 JSON.isRawJSON ( O ).
fn json_is_raw_json(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    Ok(Value::boolean(
        cx.kind_of(args.get(cx, 0)) == Some(Kind::RawJson),
    ))
}

// ===== JSON.stringify (25.5.2) =====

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
    if value.is_object() || value.is_bigint() {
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
            Kind::RawJson => {
                if let Some(obj) = value.as_object() {
                    let raw_key = cx.key("rawJSON");
                    let raw = cx.get_of(obj, raw_key)?;
                    if let Some(s) = raw.as_string() {
                        state.out.extend(cx.string_units(s));
                    }
                    if state.out.len() > cx.agent.limits.max_string_length as usize {
                        return Err(cx.range_error("Invalid string length"));
                    }
                    cx.reset_roots(mark);
                    return Ok(true);
                }
            }
            Kind::NumberObj => value = Value::number(cx.to_number(value)?),
            Kind::StringObj => value = Value::string(cx.to_string(value)?),
            Kind::BooleanObj => value = cx.agent.heap.slot(value.as_object().unwrap_or(holder), 0),
            Kind::BigIntObj => value = cx.agent.heap.slot(value.as_object().unwrap_or(holder), 0),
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
    } else if value.is_bigint() {
        return Err(cx.type_error("Do not know how to serialize a BigInt"));
    } else if let Some(object) = value.as_object() {
        if cx.is_callable(value) {
            false
        } else {
            if cx.is_array(value)? {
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
                        .get_own_property(object, key)?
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
        && cx.is_array(replacer)?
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
