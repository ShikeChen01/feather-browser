//! Public value types: `Flags`, `SyntaxError`, `OutOfBudget`, and `Captures`.

use std::fmt;
use std::str::FromStr;

/// Regular expression flags (ECMA-262 22.2.2).
///
/// The combination `unicode && unicode_sets` (`u` and `v` together) is invalid
/// and rejected by [`crate::compile`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct Flags {
    /// `d` — `hasIndices`
    pub has_indices: bool,
    /// `g` — `global`
    pub global: bool,
    /// `i` — `ignoreCase`
    pub ignore_case: bool,
    /// `m` — `multiline`
    pub multiline: bool,
    /// `s` — `dotAll`
    pub dot_all: bool,
    /// `u` — `unicode`
    pub unicode: bool,
    /// `v` — `unicodeSets`
    pub unicode_sets: bool,
    /// `y` — `sticky`
    pub sticky: bool,
}

impl Flags {
    pub const EMPTY: Flags = Flags {
        has_indices: false,
        global: false,
        ignore_case: false,
        multiline: false,
        dot_all: false,
        unicode: false,
        unicode_sets: false,
        sticky: false,
    };

    /// Parses a JavaScript flags string (e.g. `"giu"`).
    /// Rejects unknown flags, duplicate flags, and the `u`+`v` combination.
    pub fn parse(s: &str) -> Result<Flags, SyntaxError> {
        let mut flags = Flags::EMPTY;
        for (i, ch) in s.char_indices() {
            let slot = match ch {
                'd' => &mut flags.has_indices,
                'g' => &mut flags.global,
                'i' => &mut flags.ignore_case,
                'm' => &mut flags.multiline,
                's' => &mut flags.dot_all,
                'u' => &mut flags.unicode,
                'v' => &mut flags.unicode_sets,
                'y' => &mut flags.sticky,
                _ => {
                    return Err(SyntaxError {
                        message: "Invalid regular expression flags",
                        offset: i,
                    });
                }
            };
            if *slot {
                return Err(SyntaxError {
                    message: "Duplicate regular expression flag",
                    offset: i,
                });
            }
            *slot = true;
        }
        if flags.unicode && flags.unicode_sets {
            return Err(SyntaxError {
                message: "Invalid regular expression flags: 'u' and 'v' cannot both be set",
                offset: 0,
            });
        }
        Ok(flags)
    }

    /// Parses a UTF-16 flags slice.
    pub fn parse_utf16(units: &[u16]) -> Result<Flags, SyntaxError> {
        let mut flags = Flags::EMPTY;
        for (i, &u) in units.iter().enumerate() {
            let slot = match u {
                0x64 => &mut flags.has_indices,  // 'd'
                0x67 => &mut flags.global,       // 'g'
                0x69 => &mut flags.ignore_case,  // 'i'
                0x6D => &mut flags.multiline,    // 'm'
                0x73 => &mut flags.dot_all,      // 's'
                0x75 => &mut flags.unicode,      // 'u'
                0x76 => &mut flags.unicode_sets, // 'v'
                0x79 => &mut flags.sticky,       // 'y'
                _ => {
                    return Err(SyntaxError {
                        message: "Invalid regular expression flags",
                        offset: i,
                    });
                }
            };
            if *slot {
                return Err(SyntaxError {
                    message: "Duplicate regular expression flag",
                    offset: i,
                });
            }
            *slot = true;
        }
        if flags.unicode && flags.unicode_sets {
            return Err(SyntaxError {
                message: "Invalid regular expression flags: 'u' and 'v' cannot both be set",
                offset: 0,
            });
        }
        Ok(flags)
    }

    /// Whether Unicode mode (`u` or `v`) is active.
    #[inline]
    pub const fn is_unicode_mode(self) -> bool {
        self.unicode || self.unicode_sets
    }
}

impl FromStr for Flags {
    type Err = SyntaxError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Flags::parse(s)
    }
}

impl fmt::Display for Flags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.has_indices {
            f.write_str("d")?;
        }
        if self.global {
            f.write_str("g")?;
        }
        if self.ignore_case {
            f.write_str("i")?;
        }
        if self.multiline {
            f.write_str("m")?;
        }
        if self.dot_all {
            f.write_str("s")?;
        }
        if self.unicode {
            f.write_str("u")?;
        }
        if self.unicode_sets {
            f.write_str("v")?;
        }
        if self.sticky {
            f.write_str("y")?;
        }
        Ok(())
    }
}

/// Pattern or flag syntax error returned by [`crate::compile`] or [`Flags::parse`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxError {
    pub message: &'static str,
    /// UTF-16 code-unit offset in the pattern or flags where the error was detected.
    pub offset: usize,
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SyntaxError at {}: {}", self.offset, self.message)
    }
}

impl std::error::Error for SyntaxError {}

/// Returned when matching exhausts the caller-supplied step budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutOfBudget;

impl fmt::Display for OutOfBudget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("regular expression step budget exhausted")
    }
}

impl std::error::Error for OutOfBudget {}

/// Captures from a successful match, expressed as `(start, end)` UTF-16
/// code-unit half-open ranges into the matched input slice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Captures {
    spans: Vec<Option<(usize, usize)>>,
}

impl Captures {
    pub(crate) fn new(spans: Vec<Option<(usize, usize)>>) -> Self {
        Self { spans }
    }

    /// The full match span (capture group 0).
    #[inline]
    pub fn full_match(&self) -> (usize, usize) {
        self.spans[0].unwrap_or((0, 0))
    }

    /// Span of capture group `index` (`0` is the full match; `1..=group_count`
    /// are parenthesized capturing groups). Returns `None` if `index` is out of
    /// range or did not participate in the match.
    #[inline]
    pub fn get(&self, index: usize) -> Option<(usize, usize)> {
        self.spans.get(index).copied().flatten()
    }

    /// Number of capture slots including group 0 (`group_count + 1`).
    #[inline]
    pub fn len(&self) -> usize {
        self.spans.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    /// Raw slice of capture spans indexed by group number (`0..=group_count`).
    #[inline]
    pub fn spans(&self) -> &[Option<(usize, usize)>] {
        &self.spans
    }
}
