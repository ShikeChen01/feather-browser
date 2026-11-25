//! Explicit-stack backtracking virtual machine with a step budget.
//!
//! Never recurses on the native stack and never panics on any program or input.

use crate::bytecode::{Inst, Program};
use crate::charset::CompiledStringClass;
use crate::types::{Captures, OutOfBudget};
use crate::unicode;

#[inline]
fn is_lead_surrogate(u: u16) -> bool {
    (0xD800..=0xDBFF).contains(&u)
}

#[inline]
fn is_trail_surrogate(u: u16) -> bool {
    (0xDC00..=0xDFFF).contains(&u)
}

#[inline]
fn combine_surrogates(hi: u16, lo: u16) -> u32 {
    0x10000 + ((u32::from(hi) - 0xD800) << 10) + (u32::from(lo) - 0xDC00)
}

#[inline]
fn read_next(input: &[u16], pos: usize, unicode_mode: bool) -> Option<(u32, usize)> {
    let u = *input.get(pos)?;
    if unicode_mode
        && is_lead_surrogate(u)
        && let Some(&lo) = input.get(pos + 1)
        && is_trail_surrogate(lo)
    {
        return Some((combine_surrogates(u, lo), pos + 2));
    }
    Some((u32::from(u), pos + 1))
}

#[inline]
fn read_prev(input: &[u16], pos: usize, unicode_mode: bool) -> Option<(u32, usize)> {
    if pos == 0 {
        return None;
    }
    let u = input[pos - 1];
    if unicode_mode && is_trail_surrogate(u) && pos >= 2 {
        let hi = input[pos - 2];
        if is_lead_surrogate(hi) {
            return Some((combine_surrogates(hi, u), pos - 2));
        }
    }
    Some((u32::from(u), pos - 1))
}

#[inline]
fn read_step(input: &[u16], pos: usize, unicode_mode: bool, backward: bool) -> Option<(u32, usize)> {
    if backward {
        read_prev(input, pos, unicode_mode)
    } else {
        read_next(input, pos, unicode_mode)
    }
}

/// Advances `index` in `input` according to ECMA-262 `AdvanceStringIndex`.
#[inline]
pub(crate) fn advance_string_index(input: &[u16], index: usize, unicode_mode: bool) -> usize {
    if !unicode_mode || index + 1 >= input.len() {
        return index + 1;
    }
    if is_lead_surrogate(input[index]) && is_trail_surrogate(input[index + 1]) {
        index + 2
    } else {
        index + 1
    }
}

enum BacktrackEntry {
    /// Normal choice point: resume at `(pc, pos)`.
    Choice {
        pc: u32,
        pos: usize,
        cap_undo_len: usize,
        reg_undo_len: usize,
    },
    /// Continuation of a `v`-mode `StringClass` match (trying shorter lengths / single char / empty).
    StringClass {
        pc: u32,
        orig_pos: usize,
        next_stage: usize,
        cap_undo_len: usize,
        reg_undo_len: usize,
    },
}

struct LookaroundFrame {
    negated: bool,
    saved_pos: usize,
    after_pc: u32,
    bt_base: usize,
    cap_undo_len: usize,
    reg_undo_len: usize,
}

/// Reusable scratch buffers for running multiple match attempts without
/// reallocating on every candidate index.
pub(crate) struct MatcherState {
    captures: Vec<Option<usize>>,
    regs: Vec<u64>,
    bt_stack: Vec<BacktrackEntry>,
    lookarounds: Vec<LookaroundFrame>,
    cap_undo: Vec<(u32, Option<usize>)>,
    reg_undo: Vec<(u32, u64)>,
    str_buf: Vec<u32>,
}

impl MatcherState {
    pub(crate) fn new(program: &Program) -> Self {
        Self {
            captures: vec![None; (program.group_count + 1) * 2],
            regs: vec![0; program.num_regs],
            bt_stack: Vec::new(),
            lookarounds: Vec::new(),
            cap_undo: Vec::new(),
            reg_undo: Vec::new(),
            str_buf: Vec::new(),
        }
    }

    fn reset(&mut self) {
        self.captures.fill(None);
        self.regs.fill(0);
        self.bt_stack.clear();
        self.lookarounds.clear();
        self.cap_undo.clear();
        self.reg_undo.clear();
    }
}

/// Executes `program` at exactly UTF-16 offset `index` of `input`.
pub(crate) fn match_at(
    program: &Program,
    input: &[u16],
    index: usize,
    budget: &mut u64,
) -> Result<Option<Captures>, OutOfBudget> {
    if index > input.len() {
        return Ok(None);
    }
    let mut state = MatcherState::new(program);
    match_at_with_state(program, input, index, budget, &mut state)
}

/// Executes `program` at `index` reusing `state`'s scratch buffers.
pub(crate) fn match_at_with_state(
    program: &Program,
    input: &[u16],
    index: usize,
    budget: &mut u64,
    state: &mut MatcherState,
) -> Result<Option<Captures>, OutOfBudget> {
    if index > input.len() {
        return Ok(None);
    }
    state.reset();
    let unicode_mode = program.flags.is_unicode_mode();

    // ECMA-262 22.2.7.2: in Unicode mode, a start index pointing to the trail
    // surrogate of a surrogate pair refers to that pair's code point (index - 1).
    let start_pos = if unicode_mode
        && index > 0
        && index < input.len()
        && is_lead_surrogate(input[index - 1])
        && is_trail_surrogate(input[index])
    {
        index - 1
    } else {
        index
    };

    let captures = &mut state.captures;
    let regs = &mut state.regs;
    let bt_stack = &mut state.bt_stack;
    let lookarounds = &mut state.lookarounds;
    let cap_undo = &mut state.cap_undo;
    let reg_undo = &mut state.reg_undo;
    let str_buf = &mut state.str_buf;

    let mut pc: u32 = 0;
    let mut pos: usize = start_pos;
    let insts = program.insts.as_slice();

    loop {
        if *budget == 0 {
            return Err(OutOfBudget);
        }
        *budget -= 1;

        match insts[pc as usize] {
            Inst::Match => {
                let mut spans = Vec::with_capacity(program.group_count + 1);
                for g in 0..=program.group_count {
                    let s = captures[g * 2];
                    let e = captures[g * 2 + 1];
                    match (s, e) {
                        (Some(start), Some(end)) => spans.push(Some((start, end))),
                        _ => spans.push(None),
                    }
                }
                return Ok(Some(Captures::new(spans)));
            }

            Inst::LookaroundAccept => {
                // Inner pattern of the current lookaround matched.
                let frame = lookarounds.pop().expect("lookaround frame");
                // Atomic: discard all internal backtrack choices of the lookaround.
                bt_stack.truncate(frame.bt_base);
                if frame.negated {
                    // Negative lookaround's inner pattern matched -> assertion fails.
                    unwind_caps(captures, cap_undo, frame.cap_undo_len);
                    unwind_regs(regs, reg_undo, frame.reg_undo_len);
                } else {
                    // Positive lookaround succeeded: keep its captures (leaving their undo
                    // records on `cap_undo` so outer backtracking can still undo them),
                    // restore `pos`, and jump to `after_pc`.
                    pos = frame.saved_pos;
                    pc = frame.after_pc;
                    continue;
                }
            }

            Inst::Jump(target) => {
                pc = target;
                continue;
            }

            Inst::Split { first, second } => {
                bt_stack.push(BacktrackEntry::Choice {
                    pc: second,
                    pos,
                    cap_undo_len: cap_undo.len(),
                    reg_undo_len: reg_undo.len(),
                });
                pc = first;
                continue;
            }

            Inst::Fail => {}

            Inst::Char { cp, backward } => {
                if let Some((ch, next_pos)) = read_step(input, pos, unicode_mode, backward)
                    && ch == cp
                {
                    pos = next_pos;
                    pc += 1;
                    continue;
                }
            }

            Inst::CharFold { canon_cp, backward } => {
                if let Some((ch, next_pos)) = read_step(input, pos, unicode_mode, backward) {
                    let folded = if unicode_mode {
                        unicode::canonicalize_unicode(ch)
                    } else {
                        u32::from(unicode::canonicalize_non_unicode(ch as u16))
                    };
                    if folded == canon_cp {
                        pos = next_pos;
                        pc += 1;
                        continue;
                    }
                }
            }

            Inst::Dot { dot_all, backward } => {
                if let Some((ch, next_pos)) = read_step(input, pos, unicode_mode, backward)
                    && (dot_all || !unicode::is_line_terminator(ch))
                {
                    pos = next_pos;
                    pc += 1;
                    continue;
                }
            }

            Inst::Class { idx, backward } => {
                if let Some((ch, next_pos)) = read_step(input, pos, unicode_mode, backward)
                    && program.classes[idx as usize].contains(ch)
                {
                    pos = next_pos;
                    pc += 1;
                    continue;
                }
            }

            Inst::StringClass { idx, backward } => {
                let sc = &program.string_classes[idx as usize];
                if let Some((new_pos, next_stage)) =
                    try_string_class(sc, input, pos, backward, 0, str_buf)
                {
                    if next_stage <= sc.buckets.len() + 1 {
                        bt_stack.push(BacktrackEntry::StringClass {
                            pc,
                            orig_pos: pos,
                            next_stage,
                            cap_undo_len: cap_undo.len(),
                            reg_undo_len: reg_undo.len(),
                        });
                    }
                    pos = new_pos;
                    pc += 1;
                    continue;
                }
            }

            Inst::AssertStart { multiline } => {
                let ok = pos == 0
                    || (multiline && unicode::is_line_terminator(u32::from(input[pos - 1])));
                if ok {
                    pc += 1;
                    continue;
                }
            }

            Inst::AssertEnd { multiline } => {
                let ok = pos == input.len()
                    || (multiline && unicode::is_line_terminator(u32::from(input[pos])));
                if ok {
                    pc += 1;
                    continue;
                }
            }

            Inst::AssertWordBoundary {
                negated,
                ignore_case,
            } => {
                let prev_word = read_prev(input, pos, unicode_mode)
                    .is_some_and(|(cp, _)| unicode::is_word_char(cp, unicode_mode, ignore_case));
                let next_word = read_next(input, pos, unicode_mode)
                    .is_some_and(|(cp, _)| unicode::is_word_char(cp, unicode_mode, ignore_case));
                let boundary = prev_word != next_word;
                if boundary != negated {
                    pc += 1;
                    continue;
                }
            }

            Inst::SaveSlot(slot) => {
                let s = slot as usize;
                let old = captures[s];
                if old != Some(pos) {
                    if !bt_stack.is_empty() || !lookarounds.is_empty() {
                        cap_undo.push((slot, old));
                    }
                    captures[s] = Some(pos);
                }
                pc += 1;
                continue;
            }

            Inst::ClearCaptures {
                start_group,
                end_group,
            } => {
                let track = !bt_stack.is_empty() || !lookarounds.is_empty();
                for g in start_group..end_group {
                    let s0 = (g * 2) as usize;
                    let s1 = s0 + 1;
                    if let Some(old) = captures[s0] {
                        if track {
                            cap_undo.push((g * 2, Some(old)));
                        }
                        captures[s0] = None;
                    }
                    if let Some(old) = captures[s1] {
                        if track {
                            cap_undo.push((g * 2 + 1, Some(old)));
                        }
                        captures[s1] = None;
                    }
                }
                pc += 1;
                continue;
            }

            Inst::Backref {
                group,
                ignore_case,
                backward,
            } => {
                let g = group as usize;
                let span = match (captures[g * 2], captures[g * 2 + 1]) {
                    (Some(s), Some(e)) => Some((s, e)),
                    _ => None,
                };
                match span {
                    None => {
                        pc += 1;
                        continue;
                    }
                    Some((cap_s, cap_e)) => {
                        if let Some(next_pos) = match_backref(
                            input,
                            pos,
                            cap_s,
                            cap_e,
                            unicode_mode,
                            ignore_case,
                            backward,
                        ) {
                            pos = next_pos;
                            pc += 1;
                            continue;
                        }
                    }
                }
            }

            Inst::NamedBackref {
                name_idx,
                ignore_case,
                backward,
            } => {
                let groups = &program.group_names[name_idx as usize].1;
                let mut span = None;
                for &g in groups {
                    if let (Some(s), Some(e)) = (captures[g * 2], captures[g * 2 + 1]) {
                        span = Some((s, e));
                        break;
                    }
                }
                match span {
                    None => {
                        pc += 1;
                        continue;
                    }
                    Some((cap_s, cap_e)) => {
                        if let Some(next_pos) = match_backref(
                            input,
                            pos,
                            cap_s,
                            cap_e,
                            unicode_mode,
                            ignore_case,
                            backward,
                        ) {
                            pos = next_pos;
                            pc += 1;
                            continue;
                        }
                    }
                }
            }

            Inst::EnterLookaround { negated, after_pc } => {
                lookarounds.push(LookaroundFrame {
                    negated,
                    saved_pos: pos,
                    after_pc,
                    bt_base: bt_stack.len(),
                    cap_undo_len: cap_undo.len(),
                    reg_undo_len: reg_undo.len(),
                });
                pc += 1;
                continue;
            }

            Inst::SetReg { reg, val } => {
                let r = reg as usize;
                let old = regs[r];
                if old != val {
                    if !bt_stack.is_empty() || !lookarounds.is_empty() {
                        reg_undo.push((reg, old));
                    }
                    regs[r] = val;
                }
                pc += 1;
                continue;
            }

            Inst::SavePos(reg) => {
                let r = reg as usize;
                let old = regs[r];
                let new_val = pos as u64;
                if old != new_val {
                    if !bt_stack.is_empty() || !lookarounds.is_empty() {
                        reg_undo.push((reg, old));
                    }
                    regs[r] = new_val;
                }
                pc += 1;
                continue;
            }

            Inst::CheckNotEmpty(reg) => {
                if pos as u64 != regs[reg as usize] {
                    pc += 1;
                    continue;
                }
            }

            Inst::LoopHead {
                count_reg,
                min,
                max,
                greedy,
                exit_pc,
            } => {
                let count = regs[count_reg as usize];
                if max.is_some_and(|m| count >= m) {
                    pc = exit_pc;
                    continue;
                }
                if count < min {
                    // Mandatory iteration: no choice pushed.
                    pc += 1;
                    continue;
                }
                if greedy {
                    bt_stack.push(BacktrackEntry::Choice {
                        pc: exit_pc,
                        pos,
                        cap_undo_len: cap_undo.len(),
                        reg_undo_len: reg_undo.len(),
                    });
                    pc += 1;
                } else {
                    bt_stack.push(BacktrackEntry::Choice {
                        pc: pc + 1,
                        pos,
                        cap_undo_len: cap_undo.len(),
                        reg_undo_len: reg_undo.len(),
                    });
                    pc = exit_pc;
                }
                continue;
            }

            Inst::LoopTail {
                count_reg,
                pos_reg,
                min,
                head_pc,
            } => {
                let r = count_reg as usize;
                let count = regs[r];
                if !(count >= min && pos as u64 == regs[pos_reg as usize]) {
                    let next_count = count.saturating_add(1);
                    if !bt_stack.is_empty() || !lookarounds.is_empty() {
                        reg_undo.push((count_reg, count));
                    }
                    regs[r] = next_count;
                    pc = head_pc;
                    continue;
                }
            }
        }

        // Current path failed: unwind backtrack stack / lookaround stack.
        loop {
            if let Some(frame) = lookarounds.last()
                && bt_stack.len() == frame.bt_base
            {
                let frame = lookarounds.pop().unwrap();
                unwind_caps(captures, cap_undo, frame.cap_undo_len);
                unwind_regs(regs, reg_undo, frame.reg_undo_len);
                if frame.negated {
                    // Negative lookaround's inner body failed -> assertion succeeds.
                    pos = frame.saved_pos;
                    pc = frame.after_pc;
                    break;
                } else {
                    // Positive lookaround failed -> continue backtracking in outer context.
                    continue;
                }
            }

            let Some(entry) = bt_stack.pop() else {
                return Ok(None);
            };

            match entry {
                BacktrackEntry::Choice {
                    pc: next_pc,
                    pos: next_pos,
                    cap_undo_len,
                    reg_undo_len,
                } => {
                    unwind_caps(captures, cap_undo, cap_undo_len);
                    unwind_regs(regs, reg_undo, reg_undo_len);
                    pc = next_pc;
                    pos = next_pos;
                    break;
                }
                BacktrackEntry::StringClass {
                    pc: sc_pc,
                    orig_pos,
                    next_stage,
                    cap_undo_len,
                    reg_undo_len,
                } => {
                    if *budget == 0 {
                        return Err(OutOfBudget);
                    }
                    *budget -= 1;
                    unwind_caps(captures, cap_undo, cap_undo_len);
                    unwind_regs(regs, reg_undo, reg_undo_len);
                    let Inst::StringClass { idx, backward } = insts[sc_pc as usize] else {
                        unreachable!();
                    };
                    let sc = &program.string_classes[idx as usize];
                    if let Some((new_pos, next2)) =
                        try_string_class(sc, input, orig_pos, backward, next_stage, str_buf)
                    {
                        if next2 <= sc.buckets.len() + 1 {
                            bt_stack.push(BacktrackEntry::StringClass {
                                pc: sc_pc,
                                orig_pos,
                                next_stage: next2,
                                cap_undo_len: cap_undo.len(),
                                reg_undo_len: reg_undo.len(),
                            });
                        }
                        pos = new_pos;
                        pc = sc_pc + 1;
                        break;
                    }
                }
            }
        }
    }
}

#[inline]
fn unwind_caps(captures: &mut [Option<usize>], cap_undo: &mut Vec<(u32, Option<usize>)>, to: usize) {
    while cap_undo.len() > to {
        let (slot, old) = cap_undo.pop().unwrap();
        captures[slot as usize] = old;
    }
}

#[inline]
fn unwind_regs(regs: &mut [u64], reg_undo: &mut Vec<(u32, u64)>, to: usize) {
    while reg_undo.len() > to {
        let (reg, old) = reg_undo.pop().unwrap();
        regs[reg as usize] = old;
    }
}

/// Attempts to match a `v`-mode `CompiledStringClass` starting from `start_stage`:
/// - `0..buckets.len()`: multi-code-point buckets (longest first)
/// - `buckets.len()`: single code point (`sc.single`)
/// - `buckets.len() + 1`: empty string (`sc.has_empty`)
fn try_string_class(
    sc: &CompiledStringClass,
    input: &[u16],
    pos: usize,
    backward: bool,
    start_stage: usize,
    buf: &mut Vec<u32>,
) -> Option<(usize, usize)> {
    let nb = sc.buckets.len();
    for stage in start_stage..=nb + 1 {
        if stage < nb {
            let bucket = &sc.buckets[stage];
            let len = bucket.cp_len;
            buf.clear();
            let mut cur = pos;
            let mut ok = true;
            for _ in 0..len {
                match read_step(input, cur, true, backward) {
                    Some((cp, next)) => {
                        let cp = if sc.ignore_case {
                            unicode::canonicalize_unicode(cp)
                        } else {
                            cp
                        };
                        buf.push(cp);
                        cur = next;
                    }
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            if !ok {
                continue;
            }
            if backward {
                buf.reverse();
            }
            if bucket.contains(buf) {
                return Some((cur, stage + 1));
            }
        } else if stage == nb {
            if !sc.single.is_empty()
                && let Some((cp, next)) = read_step(input, pos, true, backward)
                && sc.single.contains(cp)
            {
                return Some((next, stage + 1));
            }
        } else if sc.has_empty {
            return Some((pos, stage + 2));
        }
    }
    None
}

/// Matches captured span `input[cap_s..cap_e]` against `input` at `pos` (forward or backward).
fn match_backref(
    input: &[u16],
    pos: usize,
    cap_s: usize,
    cap_e: usize,
    unicode_mode: bool,
    ignore_case: bool,
    backward: bool,
) -> Option<usize> {
    if !unicode_mode {
        let len = cap_e - cap_s;
        let (target_start, new_pos) = if backward {
            if pos < len {
                return None;
            }
            (pos - len, pos - len)
        } else {
            if pos + len > input.len() {
                return None;
            }
            (pos, pos + len)
        };
        let a = &input[cap_s..cap_e];
        let b = &input[target_start..target_start + len];
        if !ignore_case {
            return (a == b).then_some(new_pos);
        }
        for i in 0..len {
            if unicode::canonicalize_non_unicode(a[i]) != unicode::canonicalize_non_unicode(b[i]) {
                return None;
            }
        }
        return Some(new_pos);
    }

    // Unicode mode: compare code point by code point so a lone surrogate cannot
    // match half of a surrogate pair.
    let mut cur_pos = pos;
    if !backward {
        let mut cap_pos = cap_s;
        while cap_pos < cap_e {
            let (c1, next_cap) = read_next(input, cap_pos, true)?;
            let (c2, next_pos) = read_next(input, cur_pos, true)?;
            let eq = if ignore_case {
                unicode::canonicalize_unicode(c1) == unicode::canonicalize_unicode(c2)
            } else {
                c1 == c2
            };
            if !eq {
                return None;
            }
            cap_pos = next_cap;
            cur_pos = next_pos;
        }
        Some(cur_pos)
    } else {
        let mut cap_pos = cap_e;
        while cap_pos > cap_s {
            let (c1, prev_cap) = read_prev(input, cap_pos, true)?;
            let (c2, prev_pos) = read_prev(input, cur_pos, true)?;
            let eq = if ignore_case {
                unicode::canonicalize_unicode(c1) == unicode::canonicalize_unicode(c2)
            } else {
                c1 == c2
            };
            if !eq {
                return None;
            }
            cap_pos = prev_cap;
            cur_pos = prev_pos;
        }
        Some(cur_pos)
    }
}
