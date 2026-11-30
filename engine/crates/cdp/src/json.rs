//! Minimal, strict RFC 8259 JSON parser and serializer.
//!
//! Iterative (explicit stack) for both parsing and serialization with a strict
//! nesting depth cap (`MAX_DEPTH = 128`) and input byte cap so untrusted input
//! can never panic, exhaust memory, or overflow the native call stack.

use std::fmt::{self, Write as _};

/// Maximum nesting depth for JSON arrays and objects.
pub const MAX_DEPTH: usize = 128;

/// Default maximum input size accepted by [`JsonValue::parse`] (32 MiB).
pub const MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;

/// A dynamically typed JSON value (RFC 8259).
#[derive(Debug, Clone, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

/// Errors returned by the JSON parser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonError {
    InputTooLarge { len: usize, max: usize },
    DepthLimitExceeded { max: usize },
    UnexpectedEof { offset: usize },
    UnexpectedChar { ch: char, offset: usize },
    InvalidEscape { offset: usize },
    InvalidSurrogate { offset: usize },
    UnescapedControlChar { byte: u8, offset: usize },
    InvalidNumber { offset: usize },
    TrailingData { offset: usize },
    AllocationFailed,
}

impl fmt::Display for JsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JsonError::InputTooLarge { len, max } => {
                write!(f, "JSON input too large ({len} bytes, max {max})")
            }
            JsonError::DepthLimitExceeded { max } => {
                write!(f, "JSON nesting depth exceeded maximum of {max}")
            }
            JsonError::UnexpectedEof { offset } => {
                write!(f, "unexpected end of JSON input at byte {offset}")
            }
            JsonError::UnexpectedChar { ch, offset } => {
                write!(f, "unexpected character {ch:?} at byte {offset}")
            }
            JsonError::InvalidEscape { offset } => {
                write!(f, "invalid escape sequence at byte {offset}")
            }
            JsonError::InvalidSurrogate { offset } => {
                write!(f, "unpaired or invalid UTF-16 surrogate at byte {offset}")
            }
            JsonError::UnescapedControlChar { byte, offset } => {
                write!(
                    f,
                    "unescaped control character 0x{byte:02x} in string at byte {offset}"
                )
            }
            JsonError::InvalidNumber { offset } => {
                write!(f, "invalid JSON number at byte {offset}")
            }
            JsonError::TrailingData { offset } => {
                write!(f, "unexpected trailing data at byte {offset}")
            }
            JsonError::AllocationFailed => write!(f, "memory allocation failed while parsing JSON"),
        }
    }
}

impl std::error::Error for JsonError {}

impl JsonValue {
    /// Builds a JSON object from an iterator of `(key, value)` pairs.
    pub fn obj<K: Into<String>>(entries: impl IntoIterator<Item = (K, JsonValue)>) -> Self {
        JsonValue::Object(
            entries
                .into_iter()
                .map(|(k, v)| (k.into(), v))
                .collect(),
        )
    }

    /// Returns an empty JSON object `{}`.
    pub fn empty_object() -> Self {
        JsonValue::Object(Vec::new())
    }

    /// Builds a JSON array from an iterator of values.
    pub fn array(items: impl IntoIterator<Item = JsonValue>) -> Self {
        JsonValue::Array(items.into_iter().collect())
    }

    /// Returns an empty JSON array `[]`.
    pub fn empty_array() -> Self {
        JsonValue::Array(Vec::new())
    }

    /// Returns `true` if this value is `JsonValue::Null`.
    pub fn is_null(&self) -> bool {
        matches!(self, JsonValue::Null)
    }

    /// Returns the boolean if this value is `JsonValue::Bool`.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            JsonValue::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// Returns the floating-point number if this value is `JsonValue::Number`.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            JsonValue::Number(n) => Some(*n),
            _ => None,
        }
    }

    /// Returns an exact `i64` if this value is a finite integer `JsonValue::Number`
    /// within the exact `i64` range.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            JsonValue::Number(n)
                if n.is_finite()
                    && n.fract() == 0.0
                    && *n >= -9_223_372_036_854_775_808.0
                    && *n < 9_223_372_036_854_775_808.0 =>
            {
                Some(*n as i64)
            }
            _ => None,
        }
    }

    /// Returns an exact `u64` if this value is a finite non-negative integer
    /// `JsonValue::Number` within the exact `u64` range.
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            JsonValue::Number(n)
                if n.is_finite()
                    && n.fract() == 0.0
                    && *n >= 0.0
                    && *n < 18_446_744_073_709_551_616.0 =>
            {
                Some(*n as u64)
            }
            _ => None,
        }
    }

    /// Returns the string slice if this value is `JsonValue::String`.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsonValue::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    /// Returns the slice of items if this value is `JsonValue::Array`.
    pub fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            JsonValue::Array(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    /// Returns the key-value entries if this value is `JsonValue::Object`.
    pub fn as_object(&self) -> Option<&[(String, JsonValue)]> {
        match self {
            JsonValue::Object(entries) => Some(entries.as_slice()),
            _ => None,
        }
    }

    /// Looks up `key` in a `JsonValue::Object` (last-key-wins if duplicate keys exist).
    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        match self {
            JsonValue::Object(entries) => entries
                .iter()
                .rev()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v),
            _ => None,
        }
    }

    /// Looks up `key` mutably in a `JsonValue::Object` (last-key-wins).
    pub fn get_mut(&mut self, key: &str) -> Option<&mut JsonValue> {
        match self {
            JsonValue::Object(entries) => entries
                .iter_mut()
                .rev()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v),
            _ => None,
        }
    }

    /// Sets or inserts `key` on a `JsonValue::Object`. No-op on non-objects.
    pub fn set(&mut self, key: impl Into<String>, value: JsonValue) {
        if let JsonValue::Object(entries) = self {
            let key = key.into();
            if let Some((_, existing)) = entries.iter_mut().rev().find(|(k, _)| *k == key) {
                *existing = value;
            } else {
                entries.push((key, value));
            }
        }
    }

    /// Parses a JSON string using the default depth (`MAX_DEPTH`) and size (`MAX_INPUT_BYTES`) limits.
    pub fn parse(input: &str) -> Result<Self, JsonError> {
        Self::parse_with_limits(input, MAX_DEPTH, MAX_INPUT_BYTES)
    }

    /// Parses a JSON string with explicit nesting depth and input byte limits.
    pub fn parse_with_limits(
        input: &str,
        max_depth: usize,
        max_bytes: usize,
    ) -> Result<Self, JsonError> {
        if input.len() > max_bytes {
            return Err(JsonError::InputTooLarge {
                len: input.len(),
                max: max_bytes,
            });
        }
        parse_iterative(input, max_depth)
    }

    /// Serializes this value into a compact RFC 8259 JSON string iteratively.
    pub fn to_json_string(&self) -> String {
        let mut out = String::new();
        self.write_json(&mut out);
        out
    }

    /// Appends the compact RFC 8259 JSON encoding of this value into `out` iteratively.
    pub fn write_json(&self, out: &mut String) {
        enum Step<'a> {
            Value(&'a JsonValue),
            Raw(&'static str),
            Key(&'a str),
        }

        let mut stack = Vec::with_capacity(16);
        stack.push(Step::Value(self));

        while let Some(step) = stack.pop() {
            match step {
                Step::Raw(s) => out.push_str(s),
                Step::Key(k) => write_escaped_string(k, out),
                Step::Value(val) => match val {
                    JsonValue::Null => out.push_str("null"),
                    JsonValue::Bool(true) => out.push_str("true"),
                    JsonValue::Bool(false) => out.push_str("false"),
                    JsonValue::Number(n) => write_json_number(*n, out),
                    JsonValue::String(s) => write_escaped_string(s, out),
                    JsonValue::Array(items) => {
                        out.push('[');
                        stack.push(Step::Raw("]"));
                        for i in (0..items.len()).rev() {
                            stack.push(Step::Value(&items[i]));
                            if i > 0 {
                                stack.push(Step::Raw(","));
                            }
                        }
                    }
                    JsonValue::Object(entries) => {
                        out.push('{');
                        stack.push(Step::Raw("}"));
                        for i in (0..entries.len()).rev() {
                            stack.push(Step::Value(&entries[i].1));
                            stack.push(Step::Raw(":"));
                            stack.push(Step::Key(&entries[i].0));
                            if i > 0 {
                                stack.push(Step::Raw(","));
                            }
                        }
                    }
                },
            }
        }
    }
}

impl fmt::Display for JsonValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_json_string())
    }
}

impl From<bool> for JsonValue {
    fn from(v: bool) -> Self {
        JsonValue::Bool(v)
    }
}

impl From<i32> for JsonValue {
    fn from(v: i32) -> Self {
        JsonValue::Number(f64::from(v))
    }
}

impl From<i64> for JsonValue {
    fn from(v: i64) -> Self {
        JsonValue::Number(v as f64)
    }
}

impl From<u32> for JsonValue {
    fn from(v: u32) -> Self {
        JsonValue::Number(f64::from(v))
    }
}

impl From<u64> for JsonValue {
    fn from(v: u64) -> Self {
        JsonValue::Number(v as f64)
    }
}

impl From<usize> for JsonValue {
    fn from(v: usize) -> Self {
        JsonValue::Number(v as f64)
    }
}

impl From<f64> for JsonValue {
    fn from(v: f64) -> Self {
        JsonValue::Number(v)
    }
}

impl From<&str> for JsonValue {
    fn from(v: &str) -> Self {
        JsonValue::String(v.to_owned())
    }
}

impl From<String> for JsonValue {
    fn from(v: String) -> Self {
        JsonValue::String(v)
    }
}

impl From<Vec<JsonValue>> for JsonValue {
    fn from(v: Vec<JsonValue>) -> Self {
        JsonValue::Array(v)
    }
}

fn write_json_number(n: f64, out: &mut String) {
    if !n.is_finite() {
        out.push_str("null");
    } else if n == 0.0 {
        out.push('0');
    } else if n.fract() == 0.0 && (-9_007_199_254_740_991.0..=9_007_199_254_740_991.0).contains(&n)
    {
        let _ = write!(out, "{}", n as i64);
    } else {
        let _ = write!(out, "{n}");
    }
}

fn write_escaped_string(s: &str, out: &mut String) {
    out.push('"');
    let bytes = s.as_bytes();
    let mut start = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        let esc = match b {
            b'"' => Some("\\\""),
            b'\\' => Some("\\\\"),
            0x08 => Some("\\b"),
            0x0C => Some("\\f"),
            b'\n' => Some("\\n"),
            b'\r' => Some("\\r"),
            b'\t' => Some("\\t"),
            0x00..=0x1F => {
                out.push_str(&s[start..i]);
                let _ = write!(out, "\\u{b:04x}");
                start = i + 1;
                None
            }
            _ => None,
        };
        if let Some(replacement) = esc {
            out.push_str(&s[start..i]);
            out.push_str(replacement);
            start = i + 1;
        }
    }
    out.push_str(&s[start..]);
    out.push('"');
}

fn skip_ws(bytes: &[u8], pos: &mut usize) {
    while let Some(&b) = bytes.get(*pos) {
        if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
            *pos += 1;
        } else {
            break;
        }
    }
}

fn unexpected_char(input: &str, pos: usize) -> JsonError {
    match input.get(pos..).and_then(|tail| tail.chars().next()) {
        Some(ch) => JsonError::UnexpectedChar { ch, offset: pos },
        None => JsonError::UnexpectedEof { offset: pos },
    }
}

fn parse_iterative(input: &str, max_depth: usize) -> Result<JsonValue, JsonError> {
    enum Container {
        Array(Vec<JsonValue>),
        Object {
            entries: Vec<(String, JsonValue)>,
            pending_key: Option<String>,
        },
    }

    let bytes = input.as_bytes();
    let mut pos = 0usize;
    let mut stack: Vec<Container> = Vec::new();

    loop {
        skip_ws(bytes, &mut pos);
        let Some(&b) = bytes.get(pos) else {
            return Err(JsonError::UnexpectedEof { offset: pos });
        };

        let mut value = match b {
            b'[' => {
                if stack.len() >= max_depth {
                    return Err(JsonError::DepthLimitExceeded { max: max_depth });
                }
                pos += 1;
                skip_ws(bytes, &mut pos);
                if bytes.get(pos) == Some(&b']') {
                    pos += 1;
                    JsonValue::Array(Vec::new())
                } else {
                    stack
                        .try_reserve(1)
                        .map_err(|_| JsonError::AllocationFailed)?;
                    stack.push(Container::Array(Vec::new()));
                    continue;
                }
            }
            b'{' => {
                if stack.len() >= max_depth {
                    return Err(JsonError::DepthLimitExceeded { max: max_depth });
                }
                pos += 1;
                skip_ws(bytes, &mut pos);
                if bytes.get(pos) == Some(&b'}') {
                    pos += 1;
                    JsonValue::Object(Vec::new())
                } else {
                    if bytes.get(pos) != Some(&b'"') {
                        return Err(unexpected_char(input, pos));
                    }
                    let key = parse_string(input, &mut pos)?;
                    skip_ws(bytes, &mut pos);
                    if bytes.get(pos) != Some(&b':') {
                        return Err(unexpected_char(input, pos));
                    }
                    pos += 1;
                    stack
                        .try_reserve(1)
                        .map_err(|_| JsonError::AllocationFailed)?;
                    stack.push(Container::Object {
                        entries: Vec::new(),
                        pending_key: Some(key),
                    });
                    continue;
                }
            }
            b'"' => JsonValue::String(parse_string(input, &mut pos)?),
            b't' => {
                expect_literal(bytes, &mut pos, b"true", input)?;
                JsonValue::Bool(true)
            }
            b'f' => {
                expect_literal(bytes, &mut pos, b"false", input)?;
                JsonValue::Bool(false)
            }
            b'n' => {
                expect_literal(bytes, &mut pos, b"null", input)?;
                JsonValue::Null
            }
            b'-' | b'0'..=b'9' => JsonValue::Number(parse_number(input, &mut pos)?),
            _ => return Err(unexpected_char(input, pos)),
        };

        // Deliver `value` to its enclosing container (or return as root).
        loop {
            let Some(top) = stack.last_mut() else {
                skip_ws(bytes, &mut pos);
                if pos != bytes.len() {
                    return Err(JsonError::TrailingData { offset: pos });
                }
                return Ok(value);
            };

            match top {
                Container::Array(items) => {
                    items
                        .try_reserve(1)
                        .map_err(|_| JsonError::AllocationFailed)?;
                    items.push(value);
                    skip_ws(bytes, &mut pos);
                    match bytes.get(pos) {
                        Some(b',') => {
                            pos += 1;
                            break;
                        }
                        Some(b']') => {
                            pos += 1;
                            if let Some(Container::Array(done)) = stack.pop() {
                                value = JsonValue::Array(done);
                            } else {
                                return Err(JsonError::UnexpectedEof { offset: pos });
                            }
                        }
                        Some(_) => return Err(unexpected_char(input, pos)),
                        None => return Err(JsonError::UnexpectedEof { offset: pos }),
                    }
                }
                Container::Object {
                    entries,
                    pending_key,
                } => {
                    let Some(key) = pending_key.take() else {
                        return Err(JsonError::UnexpectedEof { offset: pos });
                    };
                    entries
                        .try_reserve(1)
                        .map_err(|_| JsonError::AllocationFailed)?;
                    entries.push((key, value));
                    skip_ws(bytes, &mut pos);
                    match bytes.get(pos) {
                        Some(b',') => {
                            pos += 1;
                            skip_ws(bytes, &mut pos);
                            if bytes.get(pos) != Some(&b'"') {
                                return Err(unexpected_char(input, pos));
                            }
                            let next_key = parse_string(input, &mut pos)?;
                            skip_ws(bytes, &mut pos);
                            if bytes.get(pos) != Some(&b':') {
                                return Err(unexpected_char(input, pos));
                            }
                            pos += 1;
                            *pending_key = Some(next_key);
                            break;
                        }
                        Some(b'}') => {
                            pos += 1;
                            if let Some(Container::Object { entries: done, .. }) = stack.pop() {
                                value = JsonValue::Object(done);
                            } else {
                                return Err(JsonError::UnexpectedEof { offset: pos });
                            }
                        }
                        Some(_) => return Err(unexpected_char(input, pos)),
                        None => return Err(JsonError::UnexpectedEof { offset: pos }),
                    }
                }
            }
        }
    }
}

fn expect_literal(
    bytes: &[u8],
    pos: &mut usize,
    lit: &[u8],
    input: &str,
) -> Result<(), JsonError> {
    for &expected in lit {
        match bytes.get(*pos) {
            Some(&actual) if actual == expected => *pos += 1,
            Some(_) => return Err(unexpected_char(input, *pos)),
            None => return Err(JsonError::UnexpectedEof { offset: *pos }),
        }
    }
    Ok(())
}

fn parse_hex4(bytes: &[u8], pos: &mut usize) -> Result<u16, JsonError> {
    let mut val: u16 = 0;
    for _ in 0..4 {
        let Some(&b) = bytes.get(*pos) else {
            return Err(JsonError::UnexpectedEof { offset: *pos });
        };
        let digit = match b {
            b'0'..=b'9' => u16::from(b - b'0'),
            b'a'..=b'f' => u16::from(b - b'a' + 10),
            b'A'..=b'F' => u16::from(b - b'A' + 10),
            _ => return Err(JsonError::InvalidEscape { offset: *pos }),
        };
        val = (val << 4) | digit;
        *pos += 1;
    }
    Ok(val)
}

fn parse_string(input: &str, pos: &mut usize) -> Result<String, JsonError> {
    let bytes = input.as_bytes();
    if bytes.get(*pos) != Some(&b'"') {
        return Err(unexpected_char(input, *pos));
    }
    *pos += 1;

    let mut out = String::new();
    let mut chunk_start = *pos;

    while let Some(&b) = bytes.get(*pos) {
        match b {
            b'"' => {
                let tail = &input[chunk_start..*pos];
                out.try_reserve(tail.len())
                    .map_err(|_| JsonError::AllocationFailed)?;
                out.push_str(tail);
                *pos += 1;
                return Ok(out);
            }
            b'\\' => {
                let head = &input[chunk_start..*pos];
                out.try_reserve(head.len().saturating_add(4))
                    .map_err(|_| JsonError::AllocationFailed)?;
                out.push_str(head);
                let esc_pos = *pos;
                *pos += 1;
                let Some(&esc) = bytes.get(*pos) else {
                    return Err(JsonError::UnexpectedEof { offset: *pos });
                };
                *pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = parse_hex4(bytes, pos)?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            // High surrogate must be followed by \uXXXX low surrogate.
                            if bytes.get(*pos) != Some(&b'\\')
                                || bytes.get(*pos + 1) != Some(&b'u')
                            {
                                return Err(JsonError::InvalidSurrogate { offset: esc_pos });
                            }
                            *pos += 2;
                            let low = parse_hex4(bytes, pos)?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err(JsonError::InvalidSurrogate { offset: esc_pos });
                            }
                            let combined = 0x10000
                                + ((u32::from(code - 0xD800) << 10) | u32::from(low - 0xDC00));
                            let ch = char::from_u32(combined)
                                .ok_or(JsonError::InvalidSurrogate { offset: esc_pos })?;
                            out.push(ch);
                        } else if (0xDC00..=0xDFFF).contains(&code) {
                            return Err(JsonError::InvalidSurrogate { offset: esc_pos });
                        } else {
                            let ch = char::from_u32(u32::from(code))
                                .ok_or(JsonError::InvalidEscape { offset: esc_pos })?;
                            out.push(ch);
                        }
                    }
                    _ => return Err(JsonError::InvalidEscape { offset: esc_pos }),
                }
                chunk_start = *pos;
            }
            0x00..=0x1F => {
                return Err(JsonError::UnescapedControlChar {
                    byte: b,
                    offset: *pos,
                });
            }
            _ => {
                *pos += 1;
            }
        }
    }

    Err(JsonError::UnexpectedEof { offset: *pos })
}

fn parse_number(input: &str, pos: &mut usize) -> Result<f64, JsonError> {
    let bytes = input.as_bytes();
    let start = *pos;

    if bytes.get(*pos) == Some(&b'-') {
        *pos += 1;
    }

    match bytes.get(*pos) {
        Some(b'0') => {
            *pos += 1;
            if matches!(bytes.get(*pos), Some(b'0'..=b'9')) {
                return Err(JsonError::InvalidNumber { offset: start });
            }
        }
        Some(b'1'..=b'9') => {
            *pos += 1;
            while matches!(bytes.get(*pos), Some(b'0'..=b'9')) {
                *pos += 1;
            }
        }
        _ => return Err(JsonError::InvalidNumber { offset: start }),
    }

    if bytes.get(*pos) == Some(&b'.') {
        *pos += 1;
        if !matches!(bytes.get(*pos), Some(b'0'..=b'9')) {
            return Err(JsonError::InvalidNumber { offset: start });
        }
        while matches!(bytes.get(*pos), Some(b'0'..=b'9')) {
            *pos += 1;
        }
    }

    if matches!(bytes.get(*pos), Some(b'e' | b'E')) {
        *pos += 1;
        if matches!(bytes.get(*pos), Some(b'+' | b'-')) {
            *pos += 1;
        }
        if !matches!(bytes.get(*pos), Some(b'0'..=b'9')) {
            return Err(JsonError::InvalidNumber { offset: start });
        }
        while matches!(bytes.get(*pos), Some(b'0'..=b'9')) {
            *pos += 1;
        }
    }

    let slice = &input[start..*pos];
    let n: f64 = slice
        .parse()
        .map_err(|_| JsonError::InvalidNumber { offset: start })?;
    if !n.is_finite() {
        return Err(JsonError::InvalidNumber { offset: start });
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_primitives_and_containers() {
        assert_eq!(JsonValue::parse("null"), Ok(JsonValue::Null));
        assert_eq!(JsonValue::parse("true"), Ok(JsonValue::Bool(true)));
        assert_eq!(JsonValue::parse("false"), Ok(JsonValue::Bool(false)));
        assert_eq!(JsonValue::parse("42"), Ok(JsonValue::Number(42.0)));
        assert_eq!(JsonValue::parse("-3.25e2"), Ok(JsonValue::Number(-325.0)));
        assert_eq!(JsonValue::parse("[]"), Ok(JsonValue::empty_array()));
        assert_eq!(JsonValue::parse("{}"), Ok(JsonValue::empty_object()));

        let v = JsonValue::parse(r#" { "id": 7, "ok": true, "tags": ["a", null, -1] } "#).unwrap();
        assert_eq!(v.get("id").and_then(JsonValue::as_i64), Some(7));
        assert_eq!(v.get("ok").and_then(JsonValue::as_bool), Some(true));
        let tags = v.get("tags").and_then(JsonValue::as_array).unwrap();
        assert_eq!(tags.len(), 3);
        assert_eq!(tags[0].as_str(), Some("a"));
        assert!(tags[1].is_null());
        assert_eq!(tags[2].as_i64(), Some(-1));
    }

    #[test]
    fn unicode_escapes_and_surrogate_pairs() {
        // U+1F600 GRINNING FACE = \uD83D\uDE00
        let v = JsonValue::parse(r#""hello \uD83D\uDE00 \u0041 \n\t\"\\\/""#).unwrap();
        assert_eq!(v.as_str(), Some("hello \u{1F600} A \n\t\"\\/"));

        // Lone high surrogate must fail.
        assert!(matches!(
            JsonValue::parse(r#""\uD83D""#),
            Err(JsonError::InvalidSurrogate { .. })
        ));
        // High surrogate followed by non-low surrogate must fail.
        assert!(matches!(
            JsonValue::parse(r#""\uD83D\u0041""#),
            Err(JsonError::InvalidSurrogate { .. })
        ));
        // Lone low surrogate must fail.
        assert!(matches!(
            JsonValue::parse(r#""\uDE00""#),
            Err(JsonError::InvalidSurrogate { .. })
        ));
    }

    #[test]
    fn roundtrip_escaping_and_integer_formatting() {
        let obj = JsonValue::obj([
            ("id", JsonValue::from(123_i64)),
            ("neg", JsonValue::from(-32601_i64)),
            ("zero", JsonValue::Number(-0.0)),
            ("frac", JsonValue::Number(1.5)),
            ("nan", JsonValue::Number(f64::NAN)),
            ("text", JsonValue::from("line1\n\"quoted\"\\\x01\x08\x0c\r\t")),
        ]);
        let encoded = obj.to_json_string();
        assert!(encoded.contains(r#""id":123"#));
        assert!(encoded.contains(r#""neg":-32601"#));
        assert!(encoded.contains(r#""zero":0"#));
        assert!(encoded.contains(r#""nan":null"#));
        assert!(encoded.contains(r#"\u0001"#));

        let reparsed = JsonValue::parse(&encoded).unwrap();
        assert_eq!(reparsed.get("id").and_then(JsonValue::as_i64), Some(123));
        assert_eq!(reparsed.get("neg").and_then(JsonValue::as_i64), Some(-32601));
        assert_eq!(
            reparsed.get("text").and_then(JsonValue::as_str),
            Some("line1\n\"quoted\"\\\x01\x08\x0c\r\t")
        );
        assert!(reparsed.get("nan").unwrap().is_null());
    }

    #[test]
    fn depth_limit_is_enforced_without_stack_overflow() {
        let ok_depth = format!("{}1{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
        assert!(JsonValue::parse(&ok_depth).is_ok());

        let too_deep = format!("{}1{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1));
        assert_eq!(
            JsonValue::parse(&too_deep),
            Err(JsonError::DepthLimitExceeded { max: MAX_DEPTH })
        );

        let deep_objects = format!(
            "{}1{}",
            r#"{"a":"#.repeat(MAX_DEPTH + 1),
            "}".repeat(MAX_DEPTH + 1)
        );
        assert_eq!(
            JsonValue::parse(&deep_objects),
            Err(JsonError::DepthLimitExceeded { max: MAX_DEPTH })
        );
    }

    #[test]
    fn rejects_malformed_json() {
        for bad in [
            "",
            "   ",
            "{",
            "[",
            "[1,]",
            r#"{"a":1,}"#,
            r#"{"a" 1}"#,
            "01",
            "-01",
            "+1",
            "1.",
            ".5",
            "1e",
            "1e+",
            "1e9999",
            "tru",
            "null extra",
            "\"unterminated",
            "\"raw\nnewline\"",
            "\"bad\\xescape\"",
            "NaN",
            "Infinity",
        ] {
            assert!(
                JsonValue::parse(bad).is_err(),
                "expected error for malformed input: {bad:?}"
            );
        }
    }

    #[test]
    fn duplicate_keys_last_wins() {
        let v = JsonValue::parse(r#"{"a":1,"a":2}"#).unwrap();
        assert_eq!(v.get("a").and_then(JsonValue::as_i64), Some(2));
    }
}
