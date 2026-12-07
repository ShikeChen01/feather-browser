//! RFC 9110 §14 HTTP Byte-Range (`Range` and `Content-Range`) parsing and resolution.
//!
//! Pure-Rust, panic-free implementation with hard length and range-count caps so
//! malformed or adversarial headers can never overflow or trigger large allocations.

use std::fmt;

use crate::cors::trim_http_whitespace;

/// Maximum number of byte-range specifications permitted in a single `Range` header.
pub const MAX_RANGE_SPECS: usize = 32;
/// Hard byte cap on a raw `Range` header value scanned by [`parse_range_header`].
const MAX_RANGE_HEADER_LEN: usize = 4_096;
/// Hard byte cap on a raw `Content-Range` header value scanned by [`parse_content_range`].
const MAX_CONTENT_RANGE_LEN: usize = 256;

/// A single RFC 9110 §14.1.2 byte-range specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ByteRangeSpec {
    /// Inclusive closed byte range `start-end`.
    FromTo { start: u64, end: u64 },
    /// Open-ended byte range `start-` (from `start` through the last byte).
    FromStart { start: u64 },
    /// Suffix byte range `-length` (the final `length` bytes of the representation).
    Suffix { length: u64 },
}

impl ByteRangeSpec {
    /// Resolves this specification against a representation of `total_len` bytes,
    /// returning the exact inclusive byte bounds `(first, last)` clamped to `total_len - 1`,
    /// or `None` if the range is unsatisfiable per RFC 9110 §14.1.2.
    pub fn resolve(&self, total_len: u64) -> Option<(u64, u64)> {
        if total_len == 0 {
            return None;
        }
        let max_index = total_len - 1;
        match *self {
            Self::FromTo { start, end } => {
                if start > end || start >= total_len {
                    return None;
                }
                Some((start, end.min(max_index)))
            }
            Self::FromStart { start } => {
                if start >= total_len {
                    return None;
                }
                Some((start, max_index))
            }
            Self::Suffix { length } => {
                if length == 0 {
                    return None;
                }
                if length >= total_len {
                    Some((0, max_index))
                } else {
                    Some((total_len - length, max_index))
                }
            }
        }
    }
}

impl fmt::Display for ByteRangeSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::FromTo { start, end } => write!(f, "{start}-{end}"),
            Self::FromStart { start } => write!(f, "{start}-"),
            Self::Suffix { length } => write!(f, "-{length}"),
        }
    }
}

/// Parsed RFC 9110 §14.4 `Content-Range` header for the `bytes` unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContentRange {
    /// Satisfied byte range: `bytes first-last/complete_length` or `bytes first-last/*`.
    Range {
        first: u64,
        last: u64,
        complete_length: Option<u64>,
    },
    /// Unsatisfied byte range (`416 Range Not Satisfiable`): `bytes */complete_length`.
    Unsatisfied { complete_length: u64 },
}

impl ContentRange {
    /// Serializes this `Content-Range` into its canonical RFC 9110 §14.4 header value.
    pub fn to_header_value(&self) -> String {
        self.to_string()
    }
}

impl fmt::Display for ContentRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Range {
                first,
                last,
                complete_length: Some(total),
            } => write!(f, "bytes {first}-{last}/{total}"),
            Self::Range {
                first,
                last,
                complete_length: None,
            } => write!(f, "bytes {first}-{last}/*"),
            Self::Unsatisfied { complete_length } => write!(f, "bytes */{complete_length}"),
        }
    }
}

/// Parses an RFC 9110 §14.1.2 `Range` header value using the strict `bytes=` unit.
///
/// Rejects non-`bytes` units, malformed or inverted (`start > end`) specs, empty specs,
/// overflowing integers, and headers containing more than [`MAX_RANGE_SPECS`] (32) ranges.
pub fn parse_range_header(value: &str) -> Option<Vec<ByteRangeSpec>> {
    if value.len() > MAX_RANGE_HEADER_LEN {
        return None;
    }
    let trimmed = trim_http_whitespace(value);
    let (unit, range_set) = trimmed.split_once('=')?;
    if !unit.eq_ignore_ascii_case("bytes") || range_set.is_empty() {
        return None;
    }

    let mut specs = Vec::new();
    for raw_spec in range_set.split(',') {
        if specs.len() >= MAX_RANGE_SPECS {
            return None;
        }
        let spec_str = trim_http_whitespace(raw_spec);
        let (left, right) = spec_str.split_once('-')?;
        let spec = match (left.is_empty(), right.is_empty()) {
            (true, true) => return None,
            (true, false) => {
                let length = parse_strict_u64(right)?;
                ByteRangeSpec::Suffix { length }
            }
            (false, true) => {
                let start = parse_strict_u64(left)?;
                ByteRangeSpec::FromStart { start }
            }
            (false, false) => {
                let start = parse_strict_u64(left)?;
                let end = parse_strict_u64(right)?;
                if start > end {
                    return None;
                }
                ByteRangeSpec::FromTo { start, end }
            }
        };
        if specs.try_reserve(1).is_err() {
            return None;
        }
        specs.push(spec);
    }

    if specs.is_empty() {
        None
    } else {
        Some(specs)
    }
}

/// Parses an RFC 9110 §14.4 `Content-Range` header value for the `bytes` unit.
///
/// Supports `bytes first-last/complete`, `bytes first-last/*`, and `bytes */complete`,
/// rejecting `bytes */*`, inverted bounds (`first > last`), and `last >= complete`.
pub fn parse_content_range(value: &str) -> Option<ContentRange> {
    if value.len() > MAX_CONTENT_RANGE_LEN {
        return None;
    }
    let trimmed = trim_http_whitespace(value);
    let (unit, rest) = trimmed.split_once(' ')?;
    if !unit.eq_ignore_ascii_case("bytes") || rest.is_empty() {
        return None;
    }
    let (range_part, len_part) = rest.split_once('/')?;
    if range_part.is_empty() || len_part.is_empty() {
        return None;
    }

    if range_part == "*" {
        let complete_length = parse_strict_u64(len_part)?;
        return Some(ContentRange::Unsatisfied { complete_length });
    }

    let (first_str, last_str) = range_part.split_once('-')?;
    let first = parse_strict_u64(first_str)?;
    let last = parse_strict_u64(last_str)?;
    if first > last {
        return None;
    }

    let complete_length = if len_part == "*" {
        None
    } else {
        let total = parse_strict_u64(len_part)?;
        if last >= total {
            return None;
        }
        Some(total)
    };

    Some(ContentRange::Range {
        first,
        last,
        complete_length,
    })
}

/// Parses a non-empty sequence of ASCII digits into `u64` with checked overflow.
fn parse_strict_u64(s: &str) -> Option<u64> {
    if s.is_empty() {
        return None;
    }
    let mut val: u64 = 0;
    for b in s.bytes() {
        if !b.is_ascii_digit() {
            return None;
        }
        val = val.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
    }
    Some(val)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_valid_and_invalid_range_headers() {
        assert_eq!(
            parse_range_header("bytes=0-499"),
            Some(vec![ByteRangeSpec::FromTo { start: 0, end: 499 }])
        );
        assert_eq!(
            parse_range_header("bytes=500-"),
            Some(vec![ByteRangeSpec::FromStart { start: 500 }])
        );
        assert_eq!(
            parse_range_header("bytes=-500"),
            Some(vec![ByteRangeSpec::Suffix { length: 500 }])
        );
        assert_eq!(
            parse_range_header("BYTES=0-0, 10-20, -5, 100-"),
            Some(vec![
                ByteRangeSpec::FromTo { start: 0, end: 0 },
                ByteRangeSpec::FromTo { start: 10, end: 20 },
                ByteRangeSpec::Suffix { length: 5 },
                ByteRangeSpec::FromStart { start: 100 },
            ])
        );
        assert_eq!(
            parse_range_header("bytes=-0"),
            Some(vec![ByteRangeSpec::Suffix { length: 0 }])
        );

        // Reject invalid units, syntax, inverted ranges, and overflow.
        for bad in [
            "",
            "bytes=",
            "bytes=-",
            "bytes=10-5",
            "bytes=0-1,",
            "bytes=,0-1",
            "bytes=0-1,,2-3",
            "bytes=0-1-2",
            "bytes=+0-5",
            "bytes=a-b",
            "bytes =0-5",
            "items=0-5",
            "0-5",
            "bytes=0-99999999999999999999999999",
        ] {
            assert_eq!(parse_range_header(bad), None, "should reject {bad:?}");
        }

        // Exact cap of 32 ranges succeeds; 33 ranges is rejected.
        let thirty_two = format!(
            "bytes={}",
            (0..32).map(|i| format!("{i}-{i}")).collect::<Vec<_>>().join(",")
        );
        assert_eq!(parse_range_header(&thirty_two).unwrap().len(), 32);

        let thirty_three = format!(
            "bytes={}",
            (0..33).map(|i| format!("{i}-{i}")).collect::<Vec<_>>().join(",")
        );
        assert_eq!(parse_range_header(&thirty_three), None);
    }

    #[test]
    fn resolve_byte_range_specs() {
        // Closed ranges (including clamping to total_len - 1).
        assert_eq!(
            ByteRangeSpec::FromTo { start: 0, end: 4 }.resolve(10),
            Some((0, 4))
        );
        assert_eq!(
            ByteRangeSpec::FromTo { start: 5, end: 999 }.resolve(10),
            Some((5, 9))
        );
        assert_eq!(
            ByteRangeSpec::FromTo { start: 10, end: 15 }.resolve(10),
            None
        );
        assert_eq!(
            ByteRangeSpec::FromTo { start: 5, end: 2 }.resolve(10),
            None
        );

        // Open-ended ranges.
        assert_eq!(ByteRangeSpec::FromStart { start: 0 }.resolve(10), Some((0, 9)));
        assert_eq!(ByteRangeSpec::FromStart { start: 9 }.resolve(10), Some((9, 9)));
        assert_eq!(ByteRangeSpec::FromStart { start: 10 }.resolve(10), None);

        // Suffix ranges.
        assert_eq!(ByteRangeSpec::Suffix { length: 4 }.resolve(10), Some((6, 9)));
        assert_eq!(ByteRangeSpec::Suffix { length: 10 }.resolve(10), Some((0, 9)));
        assert_eq!(ByteRangeSpec::Suffix { length: 500 }.resolve(10), Some((0, 9)));
        assert_eq!(ByteRangeSpec::Suffix { length: 0 }.resolve(10), None);

        // Empty representation: all range specs are unsatisfiable.
        assert_eq!(ByteRangeSpec::FromTo { start: 0, end: 0 }.resolve(0), None);
        assert_eq!(ByteRangeSpec::FromStart { start: 0 }.resolve(0), None);
        assert_eq!(ByteRangeSpec::Suffix { length: 5 }.resolve(0), None);
    }

    #[test]
    fn parse_and_format_content_range() {
        let r1 = parse_content_range("bytes 0-499/1234").unwrap();
        assert_eq!(
            r1,
            ContentRange::Range {
                first: 0,
                last: 499,
                complete_length: Some(1234),
            }
        );
        assert_eq!(r1.to_header_value(), "bytes 0-499/1234");

        let r2 = parse_content_range("bytes 500-999/*").unwrap();
        assert_eq!(
            r2,
            ContentRange::Range {
                first: 500,
                last: 999,
                complete_length: None,
            }
        );
        assert_eq!(r2.to_header_value(), "bytes 500-999/*");

        let r3 = parse_content_range("bytes */1234").unwrap();
        assert_eq!(r3, ContentRange::Unsatisfied { complete_length: 1234 });
        assert_eq!(r3.to_header_value(), "bytes */1234");

        let r4 = parse_content_range("bytes */0").unwrap();
        assert_eq!(r4, ContentRange::Unsatisfied { complete_length: 0 });
        assert_eq!(r4.to_header_value(), "bytes */0");

        for bad in [
            "",
            "bytes */*",
            "bytes 500-499/1000",
            "bytes 0-1000/1000",
            "bytes 0-0/0",
            "items 0-10/20",
            "bytes  0-10/20",
            "bytes 0-10/",
            "bytes /10",
            "bytes -10/20",
            "bytes 0-/20",
        ] {
            assert_eq!(parse_content_range(bad), None, "should reject {bad:?}");
        }
    }
}
