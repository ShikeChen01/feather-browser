//! Compact bytecode representation for compiled regular expressions.

use crate::charset::{CompiledClass, CompiledStringClass};
use crate::types::Flags;

#[derive(Debug, Clone, Copy)]
pub(crate) enum Inst {
    /// Top-level match succeeded.
    Match,
    /// Current lookaround body succeeded.
    LookaroundAccept,
    /// Unconditional jump.
    Jump(u32),
    /// Branch: push `second` onto the backtrack stack and continue at `first`.
    Split { first: u32, second: u32 },
    /// Fail immediately and backtrack.
    Fail,

    /// Match an exact code point (Unicode mode) or UTF-16 code unit (non-Unicode).
    Char { cp: u32, backward: bool },
    /// Match a case-folded character (`canon_cp` is already canonicalized).
    CharFold { canon_cp: u32, backward: bool },
    /// Match `.` (any char, excluding LineTerminator unless `dot_all`).
    Dot { dot_all: bool, backward: bool },
    /// Match a single character against `program.classes[idx]`.
    Class { idx: u32, backward: bool },
    /// Match a `v`-mode class containing multi-cp strings and/or empty string.
    StringClass { idx: u32, backward: bool },

    /// `^` assertion.
    AssertStart { multiline: bool },
    /// `$` assertion.
    AssertEnd { multiline: bool },
    /// `\b` (`!negated`) or `\B` (`negated`) assertion.
    AssertWordBoundary { negated: bool, ignore_case: bool },

    /// Save current `pos` into capture slot `slot` (`2*g` = start, `2*g + 1` = end).
    SaveSlot(u32),
    /// Reset capture groups `start_group..end_group` (1-based half-open) to `None`.
    ClearCaptures { start_group: u32, end_group: u32 },

    /// Numbered backreference (`group` is 1-based).
    Backref {
        group: u32,
        ignore_case: bool,
        backward: bool,
    },
    /// Named backreference (`name_idx` indexes `program.group_names`).
    NamedBackref {
        name_idx: u32,
        ignore_case: bool,
        backward: bool,
    },

    /// Enter a lookaround whose body begins at `pc + 1` and ends at `LookaroundAccept`.
    /// On success of the assertion, continues at `after_pc` with the saved `pos`.
    EnterLookaround { negated: bool, after_pc: u32 },

    /// Set scratch register `reg` to `val`.
    SetReg { reg: u32, val: u64 },
    /// Save current `pos` (as `u64`) into scratch register `reg`.
    SavePos(u32),
    /// Backtrack if `pos as u64 == regs[reg]` (empty-loop guard).
    CheckNotEmpty(u32),
    /// Head of a counted loop `{min, max}`.
    /// - If `max.is_some_and(|m| count >= m)`: jump to `exit_pc`.
    /// - If `count < min`: fall through to body (`pc + 1`).
    /// - Else if `greedy`: push choice `exit_pc`, fall through to body.
    /// - Else (lazy): push choice `pc + 1`, jump to `exit_pc`.
    LoopHead {
        count_reg: u32,
        min: u64,
        max: Option<u64>,
        greedy: bool,
        exit_pc: u32,
    },
    /// Tail of a counted loop `{min, max}`.
    /// - If `count >= min && pos as u64 == regs[pos_reg]`: backtrack (empty-loop check).
    /// - Increment `regs[count_reg]` and jump to `head_pc`.
    LoopTail {
        count_reg: u32,
        pos_reg: u32,
        min: u64,
        head_pc: u32,
    },
}

/// Compiled regular expression program.
#[derive(Debug, Clone)]
pub(crate) struct Program {
    pub(crate) flags: Flags,
    pub(crate) insts: Vec<Inst>,
    pub(crate) classes: Vec<CompiledClass>,
    pub(crate) string_classes: Vec<CompiledStringClass>,
    pub(crate) group_count: usize,
    pub(crate) group_names: Vec<(String, Vec<usize>)>,
    pub(crate) num_regs: usize,
}
