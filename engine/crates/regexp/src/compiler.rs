//! Iterative compiler from arena [`Ast`] to [`Program`] bytecode.
//!
//! Never recurses on the native call stack; handles arbitrarily deep nesting
//! via an explicit worklist.

use crate::ast::{AssertionKind, Ast, LookaroundKind, Node, NodeId};
use crate::bytecode::{Inst, Program};
use crate::charset::{CompiledClass, CompiledStringClass};
use crate::types::Flags;
use crate::unicode;

enum Task {
    Node {
        id: NodeId,
        backward: bool,
    },
    Emit(Inst),
    PatchSplitSecond {
        split_pc: u32,
    },
    EmitAltEndJump,
    FinishAlt,
    AltBranch {
        children_start: u32,
        len: u32,
        idx: u32,
        backward: bool,
    },
    FinishLookaround {
        enter_pc: u32,
    },
    FinishOptional {
        split_pc: u32,
        greedy: bool,
    },
    FinishStar {
        split_pc: u32,
        greedy: bool,
    },
    FinishLoop {
        head_pc: u32,
        count_reg: u32,
        pos_reg: u32,
        min: u64,
    },
}

pub(crate) fn compile_ast(ast: Ast, flags: Flags) -> Program {
    let unicode_mode = flags.is_unicode_mode();
    let mut insts: Vec<Inst> = Vec::with_capacity(ast.nodes.len() * 2 + 4);
    let mut classes: Vec<CompiledClass> = Vec::new();
    let mut string_classes: Vec<CompiledStringClass> = Vec::new();
    let mut num_regs: u32 = 0;

    let mut work: Vec<Task> = Vec::with_capacity(64);
    let mut alt_end_jumps: Vec<Vec<u32>> = Vec::new();

    // Top-level wrapper: SaveSlot(0) -> root -> SaveSlot(1) -> Match.
    work.push(Task::Emit(Inst::Match));
    work.push(Task::Emit(Inst::SaveSlot(1)));
    work.push(Task::Node {
        id: ast.root,
        backward: false,
    });
    work.push(Task::Emit(Inst::SaveSlot(0)));

    while let Some(task) = work.pop() {
        match task {
            Task::Emit(inst) => insts.push(inst),

            Task::PatchSplitSecond { split_pc } => {
                let target = insts.len() as u32;
                if let Inst::Split { ref mut second, .. } = insts[split_pc as usize] {
                    *second = target;
                }
            }

            Task::EmitAltEndJump => {
                let jmp_pc = insts.len() as u32;
                insts.push(Inst::Jump(0));
                if let Some(list) = alt_end_jumps.last_mut() {
                    list.push(jmp_pc);
                }
            }

            Task::FinishAlt => {
                let target = insts.len() as u32;
                if let Some(list) = alt_end_jumps.pop() {
                    for jmp_pc in list {
                        insts[jmp_pc as usize] = Inst::Jump(target);
                    }
                }
            }

            Task::AltBranch {
                children_start,
                len,
                idx,
                backward,
            } => {
                let child = ast.children[(children_start + idx) as usize];
                if idx + 1 < len {
                    let split_pc = insts.len() as u32;
                    insts.push(Inst::Split {
                        first: split_pc + 1,
                        second: 0,
                    });
                    work.push(Task::AltBranch {
                        children_start,
                        len,
                        idx: idx + 1,
                        backward,
                    });
                    work.push(Task::PatchSplitSecond { split_pc });
                    work.push(Task::EmitAltEndJump);
                    work.push(Task::Node {
                        id: child,
                        backward,
                    });
                } else {
                    work.push(Task::Node {
                        id: child,
                        backward,
                    });
                }
            }

            Task::FinishLookaround { enter_pc } => {
                let target = insts.len() as u32;
                if let Inst::EnterLookaround {
                    ref mut after_pc, ..
                } = insts[enter_pc as usize]
                {
                    *after_pc = target;
                }
            }

            Task::FinishOptional { split_pc, greedy } => {
                let target = insts.len() as u32;
                if let Inst::Split {
                    ref mut first,
                    ref mut second,
                } = insts[split_pc as usize]
                {
                    if greedy {
                        *second = target;
                    } else {
                        *first = target;
                    }
                }
            }

            Task::FinishStar { split_pc, greedy } => {
                insts.push(Inst::Jump(split_pc));
                let target = insts.len() as u32;
                if let Inst::Split {
                    ref mut first,
                    ref mut second,
                } = insts[split_pc as usize]
                {
                    if greedy {
                        *second = target;
                    } else {
                        *first = target;
                    }
                }
            }

            Task::FinishLoop {
                head_pc,
                count_reg,
                pos_reg,
                min,
            } => {
                insts.push(Inst::LoopTail {
                    count_reg,
                    pos_reg,
                    min,
                    head_pc,
                });
                let target = insts.len() as u32;
                if let Inst::LoopHead {
                    ref mut exit_pc, ..
                } = insts[head_pc as usize]
                {
                    *exit_pc = target;
                }
            }

            Task::Node { id, backward } => match ast.nodes[id as usize] {
                Node::Empty => {}

                Node::Seq { start, len } => {
                    let s = start as usize;
                    let l = len as usize;
                    if !backward {
                        for i in (0..l).rev() {
                            work.push(Task::Node {
                                id: ast.children[s + i],
                                backward: false,
                            });
                        }
                    } else {
                        // Lookbehind matches sequence items from right to left.
                        for i in 0..l {
                            work.push(Task::Node {
                                id: ast.children[s + i],
                                backward: true,
                            });
                        }
                    }
                }

                Node::Alt { start, len } => {
                    if len == 0 {
                        // Unreachable in valid ASTs, treat as empty.
                    } else if len == 1 {
                        work.push(Task::Node {
                            id: ast.children[start as usize],
                            backward,
                        });
                    } else {
                        alt_end_jumps.push(Vec::new());
                        work.push(Task::FinishAlt);
                        work.push(Task::AltBranch {
                            children_start: start,
                            len,
                            idx: 0,
                            backward,
                        });
                    }
                }

                Node::Char { cp, ignore_case } => {
                    if ignore_case {
                        let canon_cp = if unicode_mode {
                            unicode::canonicalize_unicode(cp)
                        } else {
                            u32::from(unicode::canonicalize_non_unicode(cp as u16))
                        };
                        insts.push(Inst::CharFold { canon_cp, backward });
                    } else {
                        insts.push(Inst::Char { cp, backward });
                    }
                }

                Node::Dot { dot_all } => {
                    insts.push(Inst::Dot { dot_all, backward });
                }

                Node::CharSet { idx, ignore_case } => {
                    let cs = &ast.charsets[idx as usize];
                    if cs.strings.is_empty() {
                        let compiled = CompiledClass::from_ranges(&cs.ranges);
                        if compiled.is_empty() {
                            insts.push(Inst::Fail);
                        } else {
                            let class_idx = classes.len() as u32;
                            classes.push(compiled);
                            insts.push(Inst::Class {
                                idx: class_idx,
                                backward,
                            });
                        }
                    } else {
                        let compiled = CompiledStringClass::from_charset(cs, ignore_case);
                        let sc_idx = string_classes.len() as u32;
                        string_classes.push(compiled);
                        insts.push(Inst::StringClass {
                            idx: sc_idx,
                            backward,
                        });
                    }
                }

                Node::Assertion { kind, flags: lf } => {
                    let inst = match kind {
                        AssertionKind::StartOfLine => Inst::AssertStart {
                            multiline: lf.multiline,
                        },
                        AssertionKind::EndOfLine => Inst::AssertEnd {
                            multiline: lf.multiline,
                        },
                        AssertionKind::WordBoundary => Inst::AssertWordBoundary {
                            negated: false,
                            ignore_case: lf.ignore_case,
                        },
                        AssertionKind::NotWordBoundary => Inst::AssertWordBoundary {
                            negated: true,
                            ignore_case: lf.ignore_case,
                        },
                    };
                    insts.push(inst);
                }

                Node::Capture { group, body } => {
                    let start_slot = group * 2;
                    let end_slot = group * 2 + 1;
                    if !backward {
                        work.push(Task::Emit(Inst::SaveSlot(end_slot)));
                        work.push(Task::Node {
                            id: body,
                            backward: false,
                        });
                        work.push(Task::Emit(Inst::SaveSlot(start_slot)));
                    } else {
                        // Moving right-to-left: entry is the right edge (end), exit is left edge (start).
                        work.push(Task::Emit(Inst::SaveSlot(start_slot)));
                        work.push(Task::Node {
                            id: body,
                            backward: true,
                        });
                        work.push(Task::Emit(Inst::SaveSlot(end_slot)));
                    }
                }

                Node::Lookaround { kind, body } => {
                    let (negated, inner_backward) = match kind {
                        LookaroundKind::Lookahead => (false, false),
                        LookaroundKind::NegLookahead => (true, false),
                        LookaroundKind::Lookbehind => (false, true),
                        LookaroundKind::NegLookbehind => (true, true),
                    };
                    let enter_pc = insts.len() as u32;
                    insts.push(Inst::EnterLookaround {
                        negated,
                        after_pc: 0,
                    });
                    work.push(Task::FinishLookaround { enter_pc });
                    work.push(Task::Emit(Inst::LookaroundAccept));
                    work.push(Task::Node {
                        id: body,
                        backward: inner_backward,
                    });
                }

                Node::Quantifier {
                    body,
                    min,
                    max,
                    greedy,
                    cap_start,
                    cap_end,
                } => {
                    if max == Some(0) {
                        // `{0}` or `{0,0}`: never runs body, never clears captures.
                        continue;
                    }
                    if matches!(ast.nodes[body as usize], Node::Empty) {
                        // Quantifying a pure empty body is a semantic no-op for any min/max.
                        continue;
                    }
                    let guaranteed_non_empty = is_guaranteed_non_empty(&ast, body);

                    if min == 0 && max == Some(1) {
                        // `?` / `??`
                        let split_pc = insts.len() as u32;
                        let body_pc = split_pc + 1;
                        if greedy {
                            insts.push(Inst::Split {
                                first: body_pc,
                                second: 0,
                            });
                        } else {
                            insts.push(Inst::Split {
                                first: 0,
                                second: body_pc,
                            });
                        }
                        work.push(Task::FinishOptional { split_pc, greedy });
                        if !guaranteed_non_empty {
                            let pos_reg = num_regs;
                            num_regs += 1;
                            work.push(Task::Emit(Inst::CheckNotEmpty(pos_reg)));
                            work.push(Task::Node { id: body, backward });
                            if cap_start < cap_end {
                                work.push(Task::Emit(Inst::ClearCaptures {
                                    start_group: cap_start,
                                    end_group: cap_end,
                                }));
                            }
                            work.push(Task::Emit(Inst::SavePos(pos_reg)));
                        } else {
                            work.push(Task::Node { id: body, backward });
                            if cap_start < cap_end {
                                work.push(Task::Emit(Inst::ClearCaptures {
                                    start_group: cap_start,
                                    end_group: cap_end,
                                }));
                            }
                        }
                    } else if min == 0 && max.is_none() {
                        // `*` / `*?`
                        let split_pc = insts.len() as u32;
                        let body_pc = split_pc + 1;
                        if greedy {
                            insts.push(Inst::Split {
                                first: body_pc,
                                second: 0,
                            });
                        } else {
                            insts.push(Inst::Split {
                                first: 0,
                                second: body_pc,
                            });
                        }
                        work.push(Task::FinishStar { split_pc, greedy });
                        if !guaranteed_non_empty {
                            let pos_reg = num_regs;
                            num_regs += 1;
                            work.push(Task::Emit(Inst::CheckNotEmpty(pos_reg)));
                            work.push(Task::Node { id: body, backward });
                            if cap_start < cap_end {
                                work.push(Task::Emit(Inst::ClearCaptures {
                                    start_group: cap_start,
                                    end_group: cap_end,
                                }));
                            }
                            work.push(Task::Emit(Inst::SavePos(pos_reg)));
                        } else {
                            work.push(Task::Node { id: body, backward });
                            if cap_start < cap_end {
                                work.push(Task::Emit(Inst::ClearCaptures {
                                    start_group: cap_start,
                                    end_group: cap_end,
                                }));
                            }
                        }
                    } else {
                        // General counted loop: `+`, `+?`, `{n}`, `{n,m}`, `{n,}`.
                        let count_reg = num_regs;
                        let pos_reg = num_regs + 1;
                        num_regs += 2;

                        insts.push(Inst::SetReg {
                            reg: count_reg,
                            val: 0,
                        });
                        let head_pc = insts.len() as u32;
                        insts.push(Inst::LoopHead {
                            count_reg,
                            min,
                            max,
                            greedy,
                            exit_pc: 0,
                        });
                        work.push(Task::FinishLoop {
                            head_pc,
                            count_reg,
                            pos_reg,
                            min,
                        });
                        work.push(Task::Node { id: body, backward });
                        if cap_start < cap_end {
                            work.push(Task::Emit(Inst::ClearCaptures {
                                start_group: cap_start,
                                end_group: cap_end,
                            }));
                        }
                        work.push(Task::Emit(Inst::SavePos(pos_reg)));
                    }
                }

                Node::Backref { group, ignore_case } => {
                    insts.push(Inst::Backref {
                        group,
                        ignore_case,
                        backward,
                    });
                }

                Node::NamedBackref {
                    name_idx,
                    ignore_case,
                } => {
                    insts.push(Inst::NamedBackref {
                        name_idx,
                        ignore_case,
                        backward,
                    });
                }
            },
        }
    }

    Program {
        flags,
        insts,
        classes,
        string_classes,
        group_count: ast.group_count,
        group_names: ast.group_names,
        num_regs: num_regs as usize,
    }
}

/// Conservative O(1) check whether a single leaf AST node is guaranteed to
/// consume at least one UTF-16 code unit whenever it matches.
fn is_guaranteed_non_empty(ast: &Ast, id: NodeId) -> bool {
    match ast.nodes[id as usize] {
        Node::Char { .. } | Node::Dot { .. } => true,
        Node::CharSet { idx, .. } => {
            let cs = &ast.charsets[idx as usize];
            !cs.strings.iter().any(|s| s.is_empty())
        }
        _ => false,
    }
}
