//! Arena-allocated abstract syntax tree for regular expression patterns.
//!
//! All nodes live in flat `Vec`s indexed by `u32`, so arbitrarily deep
//! nesting never consumes native call stack during construction, traversal,
//! compilation, or `Drop`.

use crate::charset::CharSet;

pub(crate) type NodeId = u32;

/// Lexically scoped flags that may be overridden by `(?ims-ims:...)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LocalFlags {
    pub(crate) ignore_case: bool,
    pub(crate) multiline: bool,
    pub(crate) dot_all: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AssertionKind {
    StartOfLine,
    EndOfLine,
    WordBoundary,
    NotWordBoundary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LookaroundKind {
    Lookahead,
    NegLookahead,
    Lookbehind,
    NegLookbehind,
}

#[derive(Debug, Clone)]
pub(crate) enum Node {
    /// Matches zero characters.
    Empty,
    /// Sequence of child nodes at `ast.children[start..start + len]`.
    Seq { start: u32, len: u32 },
    /// Disjunction of alternatives at `ast.children[start..start + len]`.
    Alt { start: u32, len: u32 },
    /// Literal code point (Unicode mode) or UTF-16 code unit (non-Unicode mode).
    Char { cp: u32, ignore_case: bool },
    /// `.` wildcard.
    Dot { dot_all: bool },
    /// Pre-evaluated character set at `ast.charsets[idx]`.
    CharSet { idx: u32, ignore_case: bool },
    /// Zero-width assertion (`^`, `$`, `\b`, `\B`).
    Assertion {
        kind: AssertionKind,
        flags: LocalFlags,
    },
    /// Capturing group `(...)` or `(?<name>...)`. `group` is 1-based.
    Capture { group: u32, body: NodeId },
    /// Lookaround assertion (`(?=...)`, `(?!...)`, `(?<=...)`, `(?<!...)`).
    Lookaround { kind: LookaroundKind, body: NodeId },
    /// Quantifier `{min, max}` on `body`.
    /// `cap_start..cap_end` is the contiguous half-open range of 1-based
    /// capture group indices contained inside `body`.
    Quantifier {
        body: NodeId,
        min: u64,
        max: Option<u64>,
        greedy: bool,
        cap_start: u32,
        cap_end: u32,
    },
    /// Numbered backreference `\1`..`\N` (`group` is 1-based).
    Backref { group: u32, ignore_case: bool },
    /// Named backreference `\k<name>` (`name_idx` indexes `ast.group_names`).
    NamedBackref { name_idx: u32, ignore_case: bool },
}

#[derive(Debug)]
pub(crate) struct Ast {
    pub(crate) nodes: Vec<Node>,
    pub(crate) children: Vec<NodeId>,
    pub(crate) charsets: Vec<CharSet>,
    pub(crate) group_count: usize,
    pub(crate) group_names: Vec<(String, Vec<usize>)>,
    pub(crate) root: NodeId,
}

impl Ast {
    pub(crate) fn new() -> Self {
        Self {
            nodes: Vec::new(),
            children: Vec::new(),
            charsets: Vec::new(),
            group_count: 0,
            group_names: Vec::new(),
            root: 0,
        }
    }

    #[inline]
    pub(crate) fn push_node(&mut self, node: Node) -> NodeId {
        let id = self.nodes.len() as NodeId;
        self.nodes.push(node);
        id
    }

    #[inline]
    pub(crate) fn push_charset(&mut self, cs: CharSet) -> u32 {
        let idx = self.charsets.len() as u32;
        self.charsets.push(cs);
        idx
    }

    pub(crate) fn push_children(&mut self, items: &[NodeId]) -> (u32, u32) {
        let start = self.children.len() as u32;
        self.children.extend_from_slice(items);
        (start, items.len() as u32)
    }
}
