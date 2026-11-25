//! Feather engine: the regular expressions of JavaScript (ECMA-262, clause
//! 22.2 and Annex B.1.2), as a compiler from pattern text to a small program
//! and a bounded, explicit-stack backtracking matcher that runs it.
//!
//! This crate knows nothing of the JavaScript interpreter: it takes a
//! pattern, flags and a string of UTF-16 code units, and answers where the
//! pattern matched and what its groups captured. The interpreter's `RegExp`
//! objects are built on it.

#![forbid(unsafe_code)]

mod ast;
mod bytecode;
mod charset;
mod compiler;
mod parser;
mod types;
mod unicode;
mod unicode_tables;
mod vm;

pub use types::{Captures, Flags, OutOfBudget, SyntaxError};
pub use unicode::UNICODE_VERSION;

use bytecode::Program;

/// A compiled JavaScript regular expression.
#[derive(Debug, Clone)]
pub struct Regex {
    program: Program,
}

/// Compiles a UTF-16 pattern with the given flags (ECMA-262 22.2.1 & Annex B.1.2).
pub fn compile(pattern: &[u16], flags: Flags) -> Result<Regex, SyntaxError> {
    let ast = parser::parse(pattern, flags)?;
    let program = compiler::compile_ast(ast, flags);
    Ok(Regex { program })
}

/// Convenience wrapper over [`compile`] for UTF-8 Rust `&str` patterns.
pub fn compile_str(pattern: &str, flags: Flags) -> Result<Regex, SyntaxError> {
    let units: Vec<u16> = pattern.encode_utf16().collect();
    compile(&units, flags)
}

impl Regex {
    /// Flags this regular expression was compiled with.
    #[inline]
    pub fn flags(&self) -> Flags {
        self.program.flags
    }

    /// Number of parenthesized capturing groups, excluding group 0.
    #[inline]
    pub fn group_count(&self) -> usize {
        self.program.group_count
    }

    /// Named capturing groups in order of first declaration.
    /// Each entry is `(name, group_indices)` where each index is 1-based;
    /// multiple indices occur when duplicate names appear in distinct alternatives.
    #[inline]
    pub fn group_names(&self) -> &[(String, Vec<usize>)] {
        &self.program.group_names
    }

    /// One attempt of `RegExpBuiltinExec`'s inner matcher at exactly `index`
    /// (in UTF-16 code units).
    ///
    /// In Unicode (`u`/`v`) mode, if `index` points to the trailing surrogate
    /// of a surrogate pair, matching begins at `index - 1`, matching
    /// `RegExpBuiltinExec`'s code-point index semantics.
    pub fn match_at(
        &self,
        input: &[u16],
        index: usize,
        budget: &mut u64,
    ) -> Result<Option<Captures>, OutOfBudget> {
        vm::match_at(&self.program, input, index, budget)
    }

    /// Runs `RegExpBuiltinExec`'s search loop starting from `start_index`:
    /// if the `y` (sticky) flag is set, attempts only `start_index`; otherwise
    /// advances via `AdvanceStringIndex` until a match is found or the end of
    /// `input` is passed.
    pub fn exec_from(
        &self,
        input: &[u16],
        start_index: usize,
        budget: &mut u64,
    ) -> Result<Option<Captures>, OutOfBudget> {
        if start_index > input.len() {
            return Ok(None);
        }
        if self.program.flags.sticky {
            return self.match_at(input, start_index, budget);
        }
        let unicode_mode = self.program.flags.is_unicode_mode();
        let mut state = vm::MatcherState::new(&self.program);
        let mut idx = start_index;
        loop {
            if let Some(caps) =
                vm::match_at_with_state(&self.program, input, idx, budget, &mut state)?
            {
                return Ok(Some(caps));
            }
            if idx >= input.len() {
                return Ok(None);
            }
            idx = vm::advance_string_index(input, idx, unicode_mode);
        }
    }

    /// Looks up the matched span of a named capturing group in `captures`.
    pub fn named_capture(&self, captures: &Captures, name: &str) -> Option<(usize, usize)> {
        let (_, indices) = self.program.group_names.iter().find(|(n, _)| n == name)?;
        for &g in indices {
            if let Some(span) = captures.get(g) {
                return Some(span);
            }
        }
        None
    }
}
