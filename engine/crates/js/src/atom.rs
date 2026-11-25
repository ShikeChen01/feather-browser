//! Interned strings.
//!
//! Every identifier, property name, string value, template chunk and regular
//! expression body in a parsed program is stored once in an [`Interner`] and
//! referred to by a 4-byte [`Atom`]. All text lives in one byte buffer; there
//! is no `String` per name.
//!
//! JavaScript strings are sequences of UTF-16 code units and may hold lone
//! surrogates (`"\uD800"`), which UTF-8 cannot represent. Atom bytes are
//! therefore WTF-8: ordinary UTF-8, except that a lone surrogate is written as
//! its three-byte generalized encoding. A surrogate pair is always stored as
//! the single four-byte character it denotes, so equal JavaScript strings have
//! equal bytes and equal atoms.

use std::borrow::Cow;
use std::fmt;
use std::num::NonZeroU32;

/// Handle of an interned string. `Option<Atom>` is also four bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Atom(NonZeroU32);

impl Atom {
    pub(crate) const fn from_index(index: u32) -> Atom {
        match NonZeroU32::new(index + 1) {
            Some(v) => Atom(v),
            None => panic!("atom index overflow"),
        }
    }

    /// Dense zero-based index, usable as a key into side tables.
    #[inline]
    pub const fn index(self) -> u32 {
        self.0.get() - 1
    }
}

impl fmt::Debug for Atom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Atom({})", self.index())
    }
}

macro_rules! well_known_atoms {
    ($($name:ident = $text:expr,)*) => {
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        #[repr(u32)]
        enum WellKnown { $($name,)* COUNT }

        /// Atoms that exist in every [`Interner`] at fixed indices.
        pub mod atoms {
            use super::{Atom, WellKnown};
            $(
                #[doc = concat!("`", $text, "`")]
                pub const $name: Atom = Atom::from_index(WellKnown::$name as u32);
            )*
        }

        const WELL_KNOWN_TEXT: [&str; WellKnown::COUNT as usize] = [$($text,)*];
    };
}

// The reserved words come first, in the order of `token::KEYWORD_KINDS`.
well_known_atoms! {
    BREAK = "break",
    CASE = "case",
    CATCH = "catch",
    CLASS = "class",
    CONST = "const",
    CONTINUE = "continue",
    DEBUGGER = "debugger",
    DEFAULT = "default",
    DELETE = "delete",
    DO = "do",
    ELSE = "else",
    ENUM = "enum",
    EXPORT = "export",
    EXTENDS = "extends",
    FALSE = "false",
    FINALLY = "finally",
    FOR = "for",
    FUNCTION = "function",
    IF = "if",
    IMPORT = "import",
    IN = "in",
    INSTANCEOF = "instanceof",
    NEW = "new",
    NULL = "null",
    RETURN = "return",
    SUPER = "super",
    SWITCH = "switch",
    THIS = "this",
    THROW = "throw",
    TRUE = "true",
    TRY = "try",
    TYPEOF = "typeof",
    VAR = "var",
    VOID = "void",
    WHILE = "while",
    WITH = "with",
    // Reserved in strict mode only.
    IMPLEMENTS = "implements",
    INTERFACE = "interface",
    LET = "let",
    PACKAGE = "package",
    PRIVATE = "private",
    PROTECTED = "protected",
    PUBLIC = "public",
    STATIC = "static",
    YIELD = "yield",
    // Contextual.
    AWAIT = "await",
    ASYNC = "async",
    OF = "of",
    GET = "get",
    SET = "set",
    AS = "as",
    FROM = "from",
    TARGET = "target",
    META = "meta",
    EVAL = "eval",
    ARGUMENTS = "arguments",
    CONSTRUCTOR = "constructor",
    PROTOTYPE = "prototype",
    PROTO = "__proto__",
    USING = "using",
    EMPTY = "",
    STAR_DEFAULT = "*default*",
}

/// Number of always-reserved words at the start of the well-known list.
pub(crate) const KEYWORD_COUNT: u32 = WellKnown::IMPLEMENTS as u32;
/// First and last strict-mode-only reserved word.
const STRICT_RESERVED_FIRST: u32 = WellKnown::IMPLEMENTS as u32;
const STRICT_RESERVED_LAST: u32 = WellKnown::YIELD as u32;

impl Atom {
    /// `implements`, `interface`, `let`, `package`, `private`, `protected`,
    /// `public`, `static` or `yield`.
    #[inline]
    pub fn is_strict_reserved(self) -> bool {
        let i = self.index();
        (STRICT_RESERVED_FIRST..=STRICT_RESERVED_LAST).contains(&i)
    }

    /// One of the words that is reserved in every context.
    #[inline]
    pub fn is_keyword(self) -> bool {
        self.index() < KEYWORD_COUNT
    }
}

/// String table. Append-only; atoms stay valid for the life of the table.
pub struct Interner {
    /// All strings, concatenated (WTF-8).
    bytes: Vec<u8>,
    /// End offset of each string in `bytes`; the start is the previous end.
    ends: Vec<u32>,
    /// Open-addressing hash table of atom index + 1 (0 marks an empty slot).
    table: Vec<u32>,
}

impl Default for Interner {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for Interner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Interner({} atoms, {} bytes)",
            self.ends.len(),
            self.bytes.len()
        )
    }
}

#[inline]
fn hash_bytes(bytes: &[u8]) -> u32 {
    // FNV-1a.
    let mut h: u32 = 0x811c_9dc5;
    for &b in bytes {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

impl Interner {
    /// A table holding only the well-known atoms.
    pub fn new() -> Interner {
        let mut it = Interner {
            bytes: Vec::with_capacity(1024),
            ends: Vec::with_capacity(128),
            table: vec![0; 256],
        };
        for text in WELL_KNOWN_TEXT {
            it.intern(text);
        }
        debug_assert_eq!(it.ends.len(), WellKnown::COUNT as usize);
        it
    }

    /// Number of distinct strings.
    pub fn len(&self) -> usize {
        self.ends.len()
    }

    /// Never true: the well-known atoms are always present.
    pub fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }

    /// Bytes of heap memory in use.
    pub fn heap_bytes(&self) -> usize {
        self.bytes.capacity() + self.ends.capacity() * 4 + self.table.capacity() * 4
    }

    /// Intern a UTF-8 string.
    pub fn intern(&mut self, text: &str) -> Atom {
        self.intern_bytes(text.as_bytes())
    }

    /// Intern WTF-8 bytes. The caller guarantees the encoding.
    pub(crate) fn intern_bytes(&mut self, text: &[u8]) -> Atom {
        let mask = self.table.len() - 1;
        let mut slot = hash_bytes(text) as usize & mask;
        loop {
            let entry = self.table[slot];
            if entry == 0 {
                break;
            }
            if self.bytes_at(entry - 1) == text {
                return Atom::from_index(entry - 1);
            }
            slot = (slot + 1) & mask;
        }
        let index = self.ends.len() as u32;
        self.bytes.extend_from_slice(text);
        self.ends.push(self.bytes.len() as u32);
        self.table[slot] = index + 1;
        if self.ends.len() * 2 > self.table.len() {
            self.grow();
        }
        Atom::from_index(index)
    }

    /// The atom of `text` if it is already interned; never adds.
    pub fn lookup(&self, text: &str) -> Option<Atom> {
        let text = text.as_bytes();
        let mask = self.table.len() - 1;
        let mut slot = hash_bytes(text) as usize & mask;
        // The table is never more than half full, so an empty slot ends
        // every probe sequence.
        loop {
            let entry = self.table[slot];
            if entry == 0 {
                return None;
            }
            if self.bytes_at(entry - 1) == text {
                return Some(Atom::from_index(entry - 1));
            }
            slot = (slot + 1) & mask;
        }
    }

    fn grow(&mut self) {
        let new_len = self.table.len() * 2;
        let mask = new_len - 1;
        let mut table = vec![0u32; new_len];
        for index in 0..self.ends.len() as u32 {
            let mut slot = hash_bytes(self.bytes_at(index)) as usize & mask;
            while table[slot] != 0 {
                slot = (slot + 1) & mask;
            }
            table[slot] = index + 1;
        }
        self.table = table;
    }

    #[inline]
    fn bytes_at(&self, index: u32) -> &[u8] {
        let i = index as usize;
        let start = if i == 0 { 0 } else { self.ends[i - 1] as usize };
        &self.bytes[start..self.ends[i] as usize]
    }

    /// The WTF-8 bytes of an atom.
    #[inline]
    pub fn bytes(&self, atom: Atom) -> &[u8] {
        match self.ends.get(atom.index() as usize) {
            Some(_) => self.bytes_at(atom.index()),
            None => &[],
        }
    }

    /// The atom as `&str`, or `None` if it contains a lone surrogate.
    /// Identifiers and property names written without escapes always succeed.
    pub fn as_str(&self, atom: Atom) -> Option<&str> {
        std::str::from_utf8(self.bytes(atom)).ok()
    }

    /// The atom as text, with each lone surrogate replaced by U+FFFD.
    pub fn to_str_lossy(&self, atom: Atom) -> Cow<'_, str> {
        match self.as_str(atom) {
            Some(s) => Cow::Borrowed(s),
            None => {
                let mut out = String::new();
                for cp in Wtf8CodePoints::new(self.bytes(atom)) {
                    out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                }
                Cow::Owned(out)
            }
        }
    }

    /// The exact JavaScript string value as UTF-16 code units.
    pub fn to_utf16(&self, atom: Atom) -> Vec<u16> {
        let mut out = Vec::new();
        for cp in Wtf8CodePoints::new(self.bytes(atom)) {
            if cp >= 0x10000 {
                let v = cp - 0x10000;
                out.push(0xD800 + (v >> 10) as u16);
                out.push(0xDC00 + (v & 0x3FF) as u16);
            } else {
                out.push(cp as u16);
            }
        }
        out
    }

    /// True if the atom holds a lone surrogate, i.e. is not well-formed Unicode.
    pub fn has_lone_surrogate(&self, atom: Atom) -> bool {
        self.as_str(atom).is_none()
    }
}

/// Iterator over the code points (including lone surrogates) of WTF-8 bytes.
pub struct Wtf8CodePoints<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Wtf8CodePoints<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Wtf8CodePoints { bytes, pos: 0 }
    }
}

impl Iterator for Wtf8CodePoints<'_> {
    type Item = u32;

    fn next(&mut self) -> Option<u32> {
        let b = self.bytes;
        let first = *b.get(self.pos)?;
        let cont = |i: usize| u32::from(b.get(i).copied().unwrap_or(0x80) & 0x3F);
        let (cp, len) = if first < 0x80 {
            (u32::from(first), 1)
        } else if first < 0xE0 {
            ((u32::from(first & 0x1F) << 6) | cont(self.pos + 1), 2)
        } else if first < 0xF0 {
            (
                (u32::from(first & 0x0F) << 12) | (cont(self.pos + 1) << 6) | cont(self.pos + 2),
                3,
            )
        } else {
            (
                (u32::from(first & 0x07) << 18)
                    | (cont(self.pos + 1) << 12)
                    | (cont(self.pos + 2) << 6)
                    | cont(self.pos + 3),
                4,
            )
        };
        self.pos += len;
        Some(cp)
    }
}

/// Append a code point (possibly a surrogate) to a WTF-8 buffer, joining a
/// trailing high surrogate with a new low surrogate into one character.
pub(crate) fn push_code_point(buf: &mut Vec<u8>, cp: u32) {
    if (0xDC00..=0xDFFF).contains(&cp) {
        let n = buf.len();
        if n >= 3 && buf[n - 3] == 0xED && (buf[n - 2] & 0xF0) == 0xA0 {
            let high = 0xD000 | (u32::from(buf[n - 2] & 0x3F) << 6) | u32::from(buf[n - 1] & 0x3F);
            let full = 0x10000 + ((high - 0xD800) << 10) + (cp - 0xDC00);
            buf.truncate(n - 3);
            if let Some(c) = char::from_u32(full) {
                let mut tmp = [0u8; 4];
                buf.extend_from_slice(c.encode_utf8(&mut tmp).as_bytes());
            }
            return;
        }
    }
    match char::from_u32(cp) {
        Some(c) => {
            let mut tmp = [0u8; 4];
            buf.extend_from_slice(c.encode_utf8(&mut tmp).as_bytes());
        }
        None if (0xD800..=0xDFFF).contains(&cp) => {
            buf.push(0xED);
            buf.push(0x80 | ((cp >> 6) & 0x3F) as u8);
            buf.push(0x80 | (cp & 0x3F) as u8);
        }
        None => buf.extend_from_slice("\u{FFFD}".as_bytes()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn well_known_indices() {
        let it = Interner::new();
        assert_eq!(it.as_str(atoms::BREAK), Some("break"));
        assert_eq!(it.as_str(atoms::WITH), Some("with"));
        assert_eq!(it.as_str(atoms::YIELD), Some("yield"));
        assert_eq!(it.as_str(atoms::PROTO), Some("__proto__"));
        assert_eq!(it.as_str(atoms::EMPTY), Some(""));
        assert!(atoms::WITH.is_keyword());
        assert!(!atoms::LET.is_keyword());
        assert!(atoms::LET.is_strict_reserved());
        assert!(atoms::YIELD.is_strict_reserved());
        assert!(!atoms::AWAIT.is_strict_reserved());
    }

    #[test]
    fn interning_is_stable_across_growth() {
        let mut it = Interner::new();
        let mut made = Vec::new();
        for i in 0..5000 {
            made.push(it.intern(&format!("name{i}")));
        }
        for (i, atom) in made.iter().enumerate() {
            assert_eq!(it.intern(&format!("name{i}")), *atom);
            assert_eq!(it.as_str(*atom).unwrap(), format!("name{i}"));
        }
        assert_eq!(it.intern("eval"), atoms::EVAL);
    }

    #[test]
    fn surrogates() {
        let mut buf = Vec::new();
        push_code_point(&mut buf, 0xD83D);
        push_code_point(&mut buf, 0xDE00);
        assert_eq!(buf, "\u{1F600}".as_bytes());

        let mut lone = Vec::new();
        push_code_point(&mut lone, 0x61);
        push_code_point(&mut lone, 0xD800);
        push_code_point(&mut lone, 0x62);
        let mut it = Interner::new();
        let a = it.intern_bytes(&lone);
        assert!(it.has_lone_surrogate(a));
        assert_eq!(it.to_utf16(a), vec![0x61, 0xD800, 0x62]);
        assert_eq!(it.to_str_lossy(a), "a\u{FFFD}b");
    }
}
