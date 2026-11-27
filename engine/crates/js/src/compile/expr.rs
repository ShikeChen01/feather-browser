//! Expressions.
//!
//! `expr(node, dst)` leaves the value in register `dst`; `expr_any(node)`
//! leaves it wherever is cheapest and says where (a variable's own
//! register, or a fresh temporary). Temporaries are released by the caller
//! through `mark` / `release`.
//!
//! A register a variable lives in is only ever written by an assignment to
//! that variable; an operand taken from such a register is copied first if
//! something evaluated later could assign to the variable (`x + (x = 2)`).

use super::scope::{NONE, Res, Storage, VarKind};
use super::{BindMode, Compiler};
use crate::ast::{AssignOp, BinaryOp, LogicalOp, NodeId, NodeKind, PropKind, UnaryOp, UpdateOp};
use crate::atom::{Atom, atoms};
use crate::bytecode::{self, op};

/// A reference (6.2.5) whose sub-expressions have been evaluated.
#[derive(Clone, Copy)]
pub(super) enum Ref {
    Var {
        id: u32,
        check: bool,
    },
    /// A global or unresolvable name, resolved when used.
    Global {
        name: u32,
    },
    /// A name whose environment was looked up into `base`.
    Named {
        name: u32,
        base: u8,
    },
    Field {
        object: u8,
        name: u32,
    },
    Index {
        object: u8,
        key: u8,
    },
    /// Not a reference: a ReferenceError when assigned to.
    Invalid,
}

fn binary_opcode(operator: BinaryOp) -> u8 {
    match operator {
        BinaryOp::Eq => op::Eq,
        BinaryOp::NotEq => op::Ne,
        BinaryOp::StrictEq => op::StrictEq,
        BinaryOp::StrictNotEq => op::StrictNe,
        BinaryOp::Lt => op::Lt,
        BinaryOp::LtEq => op::Le,
        BinaryOp::Gt => op::Gt,
        BinaryOp::GtEq => op::Ge,
        BinaryOp::Shl => op::Shl,
        BinaryOp::Shr => op::Shr,
        BinaryOp::UShr => op::UShr,
        BinaryOp::Add => op::Add,
        BinaryOp::Sub => op::Sub,
        BinaryOp::Mul => op::Mul,
        BinaryOp::Div => op::Div,
        BinaryOp::Rem => op::Mod,
        BinaryOp::Exp => op::Exp,
        BinaryOp::BitOr => op::BitOr,
        BinaryOp::BitXor => op::BitXor,
        BinaryOp::BitAnd => op::BitAnd,
        BinaryOp::In => op::In,
        BinaryOp::Instanceof => op::InstanceOf,
    }
}

fn assign_opcode(operator: AssignOp) -> u8 {
    match operator {
        AssignOp::Add => op::Add,
        AssignOp::Sub => op::Sub,
        AssignOp::Mul => op::Mul,
        AssignOp::Div => op::Div,
        AssignOp::Rem => op::Mod,
        AssignOp::Exp => op::Exp,
        AssignOp::Shl => op::Shl,
        AssignOp::Shr => op::Shr,
        AssignOp::UShr => op::UShr,
        AssignOp::BitOr => op::BitOr,
        AssignOp::BitXor => op::BitXor,
        AssignOp::BitAnd => op::BitAnd,
        AssignOp::Assign | AssignOp::And | AssignOp::Or | AssignOp::Coalesce => op::Nop,
    }
}

impl Compiler<'_> {
    pub(super) fn strip_parens(&self, mut node: NodeId) -> NodeId {
        while let NodeKind::Paren { expr } = self.p.kind(node) {
            node = expr;
        }
        node
    }

    /// An anonymous function (or arrow) expression, possibly in
    /// parentheses: it takes its name from where it is assigned.
    fn anonymous_function(&self, node: NodeId) -> Option<u32> {
        match self.p.kind(self.strip_parens(node)) {
            NodeKind::Function(id) if self.p.function(id).name.is_none() => {
                Some(super::Analysis::unit(id))
            }
            NodeKind::Arrow(id) => Some(super::Analysis::unit(id)),
            _ => None,
        }
    }

    /// NamedEvaluation: compiles `node` into `dst`, naming it `hint` if it
    /// is an anonymous function definition.
    pub(super) fn expr_named(&mut self, node: NodeId, dst: u8, hint: u32) {
        if hint != NONE
            && let Some(unit) = self.anonymous_function(node)
        {
            self.hints[unit as usize] = hint;
        }
        self.expr(node, dst);
    }

    /// Evaluates for effect only.
    pub(super) fn expr_discard(&mut self, node: NodeId) {
        let mark = self.mark();
        match self.p.kind(node) {
            NodeKind::Update {
                op: operator,
                argument,
                ..
            } => self.update(operator, true, argument, None),
            _ => {
                self.expr_any(node);
            }
        }
        self.release(mark);
    }

    /// Compiles `node` and returns the register that holds its value.
    pub(super) fn expr_any(&mut self, node: NodeId) -> u8 {
        if !self.enter() {
            return 0;
        }
        match self.p.kind(node) {
            NodeKind::Ident(name) => self.ident_any(node, name),
            NodeKind::Paren { expr } => self.expr_any(expr),
            NodeKind::Assign {
                op: operator,
                target,
                value,
            } => self.assign(operator, target, value),
            NodeKind::Sequence { expressions } => {
                let list = self.p.list(expressions);
                let Some((&last, rest)) = list.split_last() else {
                    let t = self.tmp();
                    self.emit_abc(op::LoadUndef, t, 0, 0);
                    return t;
                };
                for &expression in rest {
                    self.expr_discard(expression);
                }
                self.expr_any(last)
            }
            NodeKind::This => match self.a.res(node) {
                Res::Var { id, .. } => self.var_read(id, false),
                _ => {
                    let t = self.tmp();
                    self.expr(node, t);
                    t
                }
            },
            _ => {
                let t = self.tmp();
                self.expr(node, t);
                t
            }
        }
    }

    /// Like `expr_any`, but never returns a variable's own register when
    /// `later` (evaluated afterwards) may assign to variables.
    fn operand(&mut self, node: NodeId, later: Option<NodeId>) -> u8 {
        let before = self.mark();
        let r = self.expr_any(node);
        if u32::from(r) < before && later.is_some_and(|l| self.a.has_assign(l)) {
            let t = self.tmp();
            self.emit_abc(op::Move, t, r, 0);
            return t;
        }
        r
    }

    fn ident_any(&mut self, node: NodeId, atom: Atom) -> u8 {
        match self.a.res(node) {
            Res::Var { id, check } => self.var_read(id, check),
            _ => {
                let t = self.tmp();
                self.ident_to(node, atom, t);
                t
            }
        }
    }

    fn ident_to(&mut self, node: NodeId, atom: Atom, dst: u8) {
        match self.a.res(node) {
            Res::Var { id, check } => self.var_read_to(id, check, dst),
            Res::Global => {
                // `undefined` cannot be redefined as a global.
                if atom == self.undefined_atom() {
                    self.emit_abc(op::LoadUndef, dst, 0, 0);
                    return;
                }
                let name = self.name(atom);
                self.emit_x(op::GetGlobal, dst, 0, 0, name);
            }
            Res::Dynamic | Res::None => {
                let name = self.name(atom);
                self.emit_x(op::GetName, dst, 0, 0, name);
            }
        }
    }

    fn undefined_atom(&self) -> Atom {
        self.p.atoms().lookup("undefined").unwrap_or(atoms::EMPTY)
    }

    /// Compiles `node`, leaving its value in `dst`.
    pub(super) fn expr(&mut self, node: NodeId, dst: u8) {
        if !self.enter() {
            return;
        }
        let mark = self.mark();
        match self.p.kind(node) {
            NodeKind::Ident(name) => self.ident_to(node, name, dst),
            NodeKind::This => match self.a.res(node) {
                Res::Var { id, .. } => self.var_read_to(id, false, dst),
                _ => {
                    let unit = &self.a.funcs[self.s.unit as usize];
                    let arrow = unit.flags.contains(crate::ast::FunctionFlags::ARROW);
                    if arrow {
                        // An arrow at the top level of a script.
                        self.emit_abc(op::LoadGlobalThis, dst, 0, 0);
                    } else {
                        self.emit_abc(op::LoadThis, dst, 0, 0);
                    }
                }
            },
            NodeKind::NewTarget => match self.a.res(node) {
                Res::Var { id, .. } => self.var_read_to(id, false, dst),
                _ => self.emit_abc(op::LoadNewTarget, dst, 0, 0),
            },
            NodeKind::Null => self.emit_abc(op::LoadNull, dst, 0, 0),
            NodeKind::Bool(true) => self.emit_abc(op::LoadTrue, dst, 0, 0),
            NodeKind::Bool(false) => self.emit_abc(op::LoadFalse, dst, 0, 0),
            NodeKind::Number(n) => self.load_number(dst, n),
            NodeKind::String(atom) => self.load_string(dst, atom),
            NodeKind::Template { parts } => self.template(parts, dst),
            NodeKind::Array { elements, .. } => self.array_literal(elements, dst),
            NodeKind::Object { properties, .. } => self.object_literal(properties, dst),
            NodeKind::Function(id) | NodeKind::Arrow(id) => {
                let unit = super::Analysis::unit(id);
                self.queue.push(unit);
                self.set_span(unit, node);
                self.emit_closure(dst, unit);
            }
            NodeKind::Unary {
                op: operator,
                argument,
            } => self.unary(operator, argument, dst),
            NodeKind::Update {
                op: operator,
                prefix,
                argument,
            } => self.update(operator, prefix, argument, Some(dst)),
            NodeKind::Binary { .. } => self.binary(node, dst),
            NodeKind::Logical { .. } => self.logical(node, dst),
            NodeKind::Assign {
                op: operator,
                target,
                value,
            } => {
                let r = self.assign(operator, target, value);
                if r != dst {
                    self.emit_abc(op::Move, dst, r, 0);
                }
            }
            NodeKind::Conditional {
                test,
                consequent,
                alternate,
            } => {
                let otherwise = self.jump_unless(test);
                self.expr(consequent, dst);
                let done = self.jump();
                self.patch_all(otherwise);
                self.expr(alternate, dst);
                self.patch(done);
            }
            NodeKind::Call { .. }
            | NodeKind::Member { .. }
            | NodeKind::Index { .. }
            | NodeKind::OptionalChain { .. } => self.chain(node, dst, false),
            NodeKind::New { callee, arguments } => self.new_expression(callee, arguments, dst),
            NodeKind::Sequence { expressions } => {
                let list = self.p.list(expressions);
                if let Some((&last, rest)) = list.split_last() {
                    for &expression in rest {
                        self.expr_discard(expression);
                    }
                    self.expr(last, dst);
                } else {
                    self.emit_abc(op::LoadUndef, dst, 0, 0);
                }
            }
            NodeKind::Paren { expr } => self.expr(expr, dst),
            NodeKind::TaggedTemplate { .. } => self.chain(node, dst, false),
            NodeKind::RegExp { pattern, flags } => {
                let pat = self.name(pattern);
                let flg = self.name(flags);
                let index = self.s.regexps.len();
                self.s.regexps.push((pat, flg));
                if index <= usize::from(u16::MAX) {
                    self.emit(bytecode::abx(op::NewRegExp, dst, index as u16));
                } else {
                    self.emit_x(op::NewRegExpX, dst, 0, 0, index as u32);
                }
            }
            NodeKind::BigInt(atom) => {
                let name = self.name(atom);
                self.emit_x(op::LoadBigInt, dst, 0, 0, name);
            }
            NodeKind::Class { .. } => {
                self.unsupported("classes");
                self.emit_abc(op::LoadUndef, dst, 0, 0);
            }
            NodeKind::Yield { .. } => {
                self.unsupported("generator functions");
                self.emit_abc(op::LoadUndef, dst, 0, 0);
            }
            NodeKind::Await { .. } => {
                self.unsupported("async functions");
                self.emit_abc(op::LoadUndef, dst, 0, 0);
            }
            NodeKind::ImportCall { .. } | NodeKind::ImportMeta => {
                self.unsupported("modules");
                self.emit_abc(op::LoadUndef, dst, 0, 0);
            }
            NodeKind::Super | NodeKind::PrivateMember { .. } | NodeKind::PrivateIn { .. } => {
                self.unsupported("classes");
                self.emit_abc(op::LoadUndef, dst, 0, 0);
            }
            NodeKind::Spread { .. } => {
                // Only valid inside calls and literals, which handle it.
                self.unsupported("spread in this position");
                self.emit_abc(op::LoadUndef, dst, 0, 0);
            }
            _ => {
                self.unsupported("this syntax");
                self.emit_abc(op::LoadUndef, dst, 0, 0);
            }
        }
        self.release(mark);
    }

    pub(super) fn set_span(&mut self, unit: u32, node: NodeId) {
        let span = self.p.span(node);
        if let Some(slot) = self.spans.get_mut(unit as usize)
            && *slot == (0, 0)
        {
            *slot = (span.start, span.end);
        }
    }

    // ----- conditions -----

    /// Evaluates `test` and jumps when it is falsy. Returns the jumps.
    pub(super) fn jump_unless(&mut self, test: NodeId) -> Vec<usize> {
        let mark = self.mark();
        let inner = self.strip_parens(test);
        let mut jumps = Vec::new();
        match self.p.kind(inner) {
            NodeKind::Binary {
                op: operator @ (BinaryOp::Lt | BinaryOp::LtEq | BinaryOp::Gt | BinaryOp::GtEq),
                left,
                right,
            } => {
                let l = self.operand(left, Some(right));
                let r = self.expr_any(right);
                let opcode = match operator {
                    BinaryOp::Lt => op::JumpIfNotLt,
                    BinaryOp::LtEq => op::JumpIfNotLe,
                    BinaryOp::Gt => op::JumpIfNotGt,
                    _ => op::JumpIfNotGe,
                };
                let at = self.pc();
                self.emit_x(opcode, 0, l, r, 0);
                jumps.push(at);
            }
            NodeKind::Unary {
                op: UnaryOp::Not,
                argument,
            } => {
                let r = self.expr_any(argument);
                jumps.push(self.jump_if(op::JumpIfTrue, r));
            }
            NodeKind::Logical {
                op: LogicalOp::And,
                left,
                right,
            } => {
                jumps = self.jump_unless(left);
                jumps.extend(self.jump_unless(right));
            }
            _ => {
                let r = self.expr_any(test);
                jumps.push(self.jump_if(op::JumpIfFalse, r));
            }
        }
        self.release(mark);
        jumps
    }

    // ----- operators -----

    fn unary(&mut self, operator: UnaryOp, argument: NodeId, dst: u8) {
        match operator {
            UnaryOp::Minus => {
                if let NodeKind::Number(n) = self.p.kind(argument) {
                    self.load_number(dst, -n);
                    return;
                }
                let r = self.expr_any(argument);
                self.emit_abc(op::Neg, dst, r, 0);
            }
            UnaryOp::Plus => {
                let r = self.expr_any(argument);
                self.emit_abc(op::Plus, dst, r, 0);
            }
            UnaryOp::Not => {
                let r = self.expr_any(argument);
                self.emit_abc(op::Not, dst, r, 0);
            }
            UnaryOp::BitNot => {
                let r = self.expr_any(argument);
                self.emit_abc(op::BitNot, dst, r, 0);
            }
            UnaryOp::Void => {
                self.expr_discard(argument);
                self.emit_abc(op::LoadUndef, dst, 0, 0);
            }
            UnaryOp::Typeof => {
                let inner = self.strip_parens(argument);
                if let NodeKind::Ident(atom) = self.p.kind(inner) {
                    match self.a.res(inner) {
                        Res::Var { .. } => {}
                        Res::Global => {
                            let name = self.name(atom);
                            self.emit_x(op::GetGlobalT, dst, 0, 0, name);
                            self.emit_abc(op::Typeof, dst, dst, 0);
                            return;
                        }
                        _ => {
                            let name = self.name(atom);
                            self.emit_x(op::GetNameT, dst, 0, 0, name);
                            self.emit_abc(op::Typeof, dst, dst, 0);
                            return;
                        }
                    }
                }
                let r = self.expr_any(argument);
                self.emit_abc(op::Typeof, dst, r, 0);
            }
            UnaryOp::Delete => self.delete(argument, dst),
        }
    }

    fn delete(&mut self, argument: NodeId, dst: u8) {
        let inner = self.strip_parens(argument);
        match self.p.kind(inner) {
            NodeKind::Member {
                object, property, ..
            } => {
                if matches!(self.p.kind(object), NodeKind::Super) {
                    self.unsupported("classes");
                    return;
                }
                let o = self.expr_any(object);
                let name = self.name(property);
                self.emit_site(op::DeleteField, dst, o, name);
            }
            NodeKind::Index { object, index, .. } => {
                if matches!(self.p.kind(object), NodeKind::Super) {
                    self.unsupported("classes");
                    return;
                }
                let o = self.operand(object, Some(index));
                let k = self.expr_any(index);
                self.emit_abc(op::DeleteIndex, dst, o, k);
            }
            NodeKind::OptionalChain { expr } => {
                // `delete a?.b` is true when the chain short-circuits.
                self.s.chains.push(Vec::new());
                self.delete(expr, dst);
                let jumps = self.s.chains.pop().unwrap_or_default();
                if !jumps.is_empty() {
                    let done = self.jump();
                    self.patch_all(jumps);
                    self.emit_abc(op::LoadTrue, dst, 0, 0);
                    self.patch(done);
                }
            }
            NodeKind::Ident(atom) => match self.a.res(inner) {
                // A declared binding cannot be deleted.
                Res::Var { .. } => self.emit_abc(op::LoadFalse, dst, 0, 0),
                _ => {
                    let name = self.name(atom);
                    self.emit_x(op::DeleteName, dst, 0, 0, name);
                }
            },
            _ => {
                self.expr_discard(argument);
                self.emit_abc(op::LoadTrue, dst, 0, 0);
            }
        }
    }

    /// A chain of binary operators, left-deep, without recursion on the
    /// left spine.
    fn binary(&mut self, node: NodeId, dst: u8) {
        let mut spine = Vec::new();
        let mut current = node;
        while let NodeKind::Binary {
            op: operator,
            left,
            right,
        } = self.p.kind(current)
        {
            spine.push((operator, right));
            current = left;
        }
        // `current` is the leftmost operand.
        let Some((first_op, first_right)) = spine.pop() else {
            return;
        };
        let last = spine.is_empty();
        let acc = if last { dst } else { self.tmp() };
        {
            let mark = self.mark();
            let l = self.operand(current, Some(first_right));
            self.binary_op(first_op, acc, l, first_right);
            self.release(mark);
        }
        while let Some((operator, right)) = spine.pop() {
            let target = if spine.is_empty() { dst } else { acc };
            let mark = self.mark();
            self.binary_op(operator, target, acc, right);
            self.release(mark);
        }
    }

    /// `R[dst] = R[left] op <right>`.
    fn binary_op(&mut self, operator: BinaryOp, dst: u8, left: u8, right: NodeId) {
        // A small integer on the right of `+` or `-` needs no register.
        if matches!(operator, BinaryOp::Add | BinaryOp::Sub)
            && let NodeKind::Number(n) = self.p.kind(right)
        {
            let i = n as i8;
            if f64::from(i) == n && (i != 0 || n.is_sign_positive()) {
                let opcode = if operator == BinaryOp::Add {
                    op::AddI
                } else {
                    op::SubI
                };
                self.emit_abc(opcode, dst, left, i as u8);
                return;
            }
        }
        let r = self.expr_any(right);
        self.emit_abc(binary_opcode(operator), dst, left, r);
    }

    /// `a && b`, `a || b`, `a ?? b`, left-deep chains included.
    fn logical(&mut self, node: NodeId, dst: u8) {
        let mut spine = Vec::new();
        let mut current = node;
        while let NodeKind::Logical {
            op: operator,
            left,
            right,
        } = self.p.kind(current)
        {
            spine.push((operator, right));
            current = left;
        }
        self.expr(current, dst);
        while let Some((operator, right)) = spine.pop() {
            let opcode = match operator {
                LogicalOp::And => op::JumpIfFalse,
                LogicalOp::Or => op::JumpIfTrue,
                LogicalOp::Coalesce => op::JumpIfNotNullish,
            };
            let skip = self.jump_if(opcode, dst);
            self.expr(right, dst);
            self.patch(skip);
        }
    }

    fn template(&mut self, parts: crate::ast::NodeList, dst: u8) {
        let parts = self.p.list(parts).to_vec();
        let mut started = false;
        for part in parts {
            match self.p.kind(part) {
                NodeKind::TemplateElement { cooked, .. } => {
                    let atom = cooked.unwrap_or(atoms::EMPTY);
                    if atom == atoms::EMPTY && started {
                        continue;
                    }
                    if started {
                        let t = self.tmp();
                        self.load_string(t, atom);
                        self.emit_abc(op::Add, dst, dst, t);
                        self.release(u32::from(t));
                    } else {
                        self.load_string(dst, atom);
                        started = true;
                    }
                }
                _ => {
                    let mark = self.mark();
                    let t = self.tmp();
                    self.expr(part, t);
                    self.emit_abc(op::ToString, t, t, 0);
                    self.emit_abc(op::Add, dst, dst, t);
                    self.release(mark);
                }
            }
        }
        if !started {
            self.load_string(dst, atoms::EMPTY);
        }
    }

    // ----- literals -----

    fn array_literal(&mut self, elements: crate::ast::NodeList, dst: u8) {
        let elements = self.p.list(elements).to_vec();
        let capacity = elements.len().min(u16::MAX as usize) as u16;
        self.emit(bytecode::abx(op::NewArray, dst, capacity));
        for element in elements {
            let mark = self.mark();
            match self.p.kind(element) {
                NodeKind::Elision => {
                    let t = self.tmp();
                    self.emit_abc(op::LoadHole, t, 0, 0);
                    self.emit_abc(op::ArrayPush, dst, t, 0);
                }
                NodeKind::Spread { argument } => {
                    let r = self.expr_any(argument);
                    self.emit_abc(op::ArraySpread, dst, r, 0);
                }
                _ => {
                    let r = self.expr_any(element);
                    self.emit_abc(op::ArrayPush, dst, r, 0);
                }
            }
            self.release(mark);
        }
    }

    /// The name a non-computed property key denotes.
    pub(super) fn key_name(&mut self, key: NodeId) -> Option<u32> {
        match self.p.kind(key) {
            NodeKind::Name(atom) | NodeKind::String(atom) => Some(self.name(atom)),
            NodeKind::Number(n) => {
                let text = crate::number_to_string(n);
                Some(self.names.text(&text))
            }
            NodeKind::BigInt(atom) => {
                let text = std::str::from_utf8(self.p.atoms().bytes(atom)).ok()?;
                let bi = feather_bigint::BigInt::parse_str(text).ok()?;
                Some(self.names.text(&bi.to_decimal_string()))
            }
            _ => None,
        }
    }

    /// Is the name the canonical form of an array index? Such keys go
    /// through the element path.
    fn name_is_index(&self, name: u32) -> bool {
        let start = if name == 0 {
            0
        } else {
            self.names.ends[name as usize - 1] as usize
        };
        let end = self.names.ends[name as usize] as usize;
        crate::heap::string::parse_array_index(&self.names.bytes[start..end]).is_some()
    }

    fn load_name(&mut self, dst: u8, name: u32) {
        self.emit_x(op::LoadStr, dst, 0, 0, name);
    }

    fn object_literal(&mut self, properties: crate::ast::NodeList, dst: u8) {
        let properties = self.p.list(properties).to_vec();
        self.emit_abc(op::NewObject, dst, 0, 0);
        for property in properties {
            let mark = self.mark();
            match self.p.kind(property) {
                NodeKind::Spread { argument } => {
                    let r = self.expr_any(argument);
                    self.emit_abc(op::CopyDataProps, dst, r, 0);
                }
                NodeKind::Property { key, value, flags } => {
                    let is_function = matches!(self.p.kind(value), NodeKind::Function(_));
                    if is_function && (flags.method || flags.kind != PropKind::Init) {
                        // The source text of a method is the whole member.
                        if let NodeKind::Function(id) = self.p.kind(value) {
                            self.set_span(super::Analysis::unit(id), property);
                        }
                    }
                    if flags.computed {
                        let k = self.tmp();
                        self.expr(key, k);
                        self.emit_abc(op::ToPropertyKey, k, k, 0);
                        let v = self.tmp();
                        self.expr(value, v);
                        match flags.kind {
                            PropKind::Init => {
                                if self.anonymous_function(value).is_some() || flags.method {
                                    self.emit_abc(op::SetFunctionName, v, k, 0);
                                }
                                self.emit_abc(op::DefineIndex, dst, k, v);
                            }
                            PropKind::Get => {
                                self.emit_abc(op::SetFunctionName, v, k, 1);
                                self.emit_abc(op::DefineGetter, dst, k, v);
                            }
                            PropKind::Set => {
                                self.emit_abc(op::SetFunctionName, v, k, 2);
                                self.emit_abc(op::DefineSetter, dst, k, v);
                            }
                        }
                    } else {
                        let Some(name) = self.key_name(key) else {
                            self.unsupported("this property key");
                            self.release(mark);
                            continue;
                        };
                        match flags.kind {
                            PropKind::Init => {
                                let is_proto = !flags.shorthand
                                    && !flags.method
                                    && matches!(
                                        self.p.kind(key),
                                        NodeKind::Name(a) | NodeKind::String(a) if a == atoms::PROTO
                                    );
                                let v = self.tmp();
                                if is_proto {
                                    self.expr(value, v);
                                    self.emit_abc(op::SetProto, dst, v, 0);
                                } else {
                                    if flags.method
                                        && let NodeKind::Function(id) = self.p.kind(value)
                                    {
                                        self.hints[super::Analysis::unit(id) as usize] = name;
                                    }
                                    self.expr_named(value, v, name);
                                    if self.name_is_index(name) {
                                        let k = self.tmp();
                                        self.load_name(k, name);
                                        self.emit_abc(op::ToPropertyKey, k, k, 0);
                                        self.emit_abc(op::DefineIndex, dst, k, v);
                                    } else {
                                        self.emit_site(op::DefineField, dst, v, name);
                                    }
                                }
                            }
                            PropKind::Get | PropKind::Set => {
                                let prefix = if flags.kind == PropKind::Get {
                                    "get "
                                } else {
                                    "set "
                                };
                                if let NodeKind::Function(id) = self.p.kind(value) {
                                    let mut text = prefix.as_bytes().to_vec();
                                    text.extend_from_slice(self.name_bytes(name));
                                    let full = self.names.bytes(&text);
                                    self.hints[super::Analysis::unit(id) as usize] = full;
                                }
                                let k = self.tmp();
                                self.load_name(k, name);
                                self.emit_abc(op::ToPropertyKey, k, k, 0);
                                let v = self.tmp();
                                self.expr(value, v);
                                let opcode = if flags.kind == PropKind::Get {
                                    op::DefineGetter
                                } else {
                                    op::DefineSetter
                                };
                                self.emit_abc(opcode, dst, k, v);
                            }
                        }
                    }
                }
                _ => self.unsupported("this object literal member"),
            }
            self.release(mark);
        }
    }

    fn name_bytes(&self, name: u32) -> &[u8] {
        let start = if name == 0 {
            0
        } else {
            self.names.ends[name as usize - 1] as usize
        };
        let end = self.names.ends[name as usize] as usize;
        &self.names.bytes[start..end]
    }

    // ----- member, index and call chains -----

    fn optional_jump(&mut self, r: u8) {
        if self.s.chains.is_empty() {
            return;
        }
        let at = self.jump_if(op::JumpIfNullish, r);
        if let Some(jumps) = self.s.chains.last_mut() {
            jumps.push(at);
        }
    }

    /// Compiles a member / index / call chain (or an optional chain) into
    /// `dst`. With `want_this`, `dst` must be the topmost temporary and
    /// `dst + 1` receives the `this` value a call of the result would get.
    pub(super) fn chain(&mut self, node: NodeId, dst: u8, want_this: bool) {
        if !self.enter() {
            return;
        }
        // The chain is built in a register `r` with `r + 1` free for the
        // `this` of a call: use `dst` when it is on top of the stack.
        let on_top = u32::from(dst) + 1 == self.mark();
        let r = if on_top { dst } else { self.tmp() };
        let this_reg = self.tmp();
        debug_assert!(self.s.failed.is_some() || this_reg == r + 1);
        let base_mark = self.mark();

        if let NodeKind::OptionalChain { expr } = self.p.kind(node) {
            self.s.chains.push(Vec::new());
            self.chain_steps(expr, r, want_this);
            let jumps = self.s.chains.pop().unwrap_or_default();
            if !jumps.is_empty() {
                let done = self.jump();
                self.patch_all(jumps);
                self.emit_abc(op::LoadUndef, r, 0, 0);
                if want_this {
                    self.emit_abc(op::LoadUndef, this_reg, 0, 0);
                }
                self.patch(done);
            }
        } else {
            self.chain_steps(node, r, want_this);
        }
        self.release(base_mark);
        if r != dst {
            self.emit_abc(op::Move, dst, r, 0);
            if want_this {
                self.emit_abc(op::Move, dst + 1, this_reg, 0);
            }
        }
        if !want_this {
            // `this_reg` was only scratch space.
            self.release(u32::from(this_reg));
        }
    }

    /// The steps of a chain, iteratively: each step turns the value in `r`
    /// into the next one. `r + 1` is the `this` slot.
    fn chain_steps(&mut self, node: NodeId, r: u8, want_this: bool) {
        let mut spine = Vec::new();
        let mut current = node;
        loop {
            match self.p.kind(current) {
                NodeKind::Member { object, .. } | NodeKind::Index { object, .. } => {
                    spine.push(current);
                    current = object;
                }
                NodeKind::Call { callee, .. } => {
                    spine.push(current);
                    current = callee;
                }
                // A tagged template calls its tag like a call does.
                NodeKind::TaggedTemplate { tag, .. } => {
                    spine.push(current);
                    current = tag;
                }
                _ => break,
            }
        }
        let this_reg = r + 1;
        // Does the step after position `i` (counting from the innermost)
        // call the value this step produces?
        let calls_next = |spine: &[NodeId], p: &crate::ast::Program, remaining: usize| {
            if remaining == 0 {
                want_this
            } else {
                matches!(
                    p.kind(spine[remaining - 1]),
                    NodeKind::Call { .. } | NodeKind::TaggedTemplate { .. }
                )
            }
        };

        // The base: the innermost expression.
        let mut base = current;
        let mut has_this = false;
        let base_called = calls_next(&spine, self.p, spine.len());
        if base_called && matches!(self.p.kind(self.strip_parens(base)), NodeKind::Ident(_)) {
            // `(f)()` calls what the name refers to, `this` of a `with`
            // object and all; `(eval)(s)` is a direct eval.
            base = self.strip_parens(base);
        }
        let mut direct_eval = false;
        match self.p.kind(base) {
            NodeKind::Super => {
                self.unsupported("classes");
                self.emit_abc(op::LoadUndef, r, 0, 0);
            }
            NodeKind::Ident(atom) if base_called => {
                // A call of a name found in a `with` object passes that
                // object as `this`.
                match self.a.res(base) {
                    Res::Dynamic | Res::None => {
                        let name = self.name(atom);
                        self.emit_x(op::GetNameCall, r, 0, 0, name);
                        has_this = true;
                    }
                    _ => self.ident_to(base, atom, r),
                }
                direct_eval = atom == atoms::EVAL && !spine.is_empty();
            }
            NodeKind::Paren { .. } | NodeKind::OptionalChain { .. } if base_called => {
                // `(a.b)()` and `(a?.b)()` keep `a` as `this`.
                let inner = self.strip_parens(base);
                if matches!(
                    self.p.kind(inner),
                    NodeKind::Member { .. }
                        | NodeKind::Index { .. }
                        | NodeKind::OptionalChain { .. }
                ) {
                    self.chain_inner(inner, r);
                    has_this = true;
                } else {
                    self.expr(base, r);
                }
            }
            _ => self.expr(base, r),
        }

        let mut first = true;
        while let Some(step) = spine.pop() {
            let called = calls_next(&spine, self.p, spine.len());
            let mark = self.mark();
            match self.p.kind(step) {
                NodeKind::Member {
                    property, optional, ..
                } => {
                    if optional {
                        self.optional_jump(r);
                    }
                    let name = self.name(property);
                    if called {
                        self.emit_abc(op::Move, this_reg, r, 0);
                        self.emit_site(op::GetField, r, this_reg, name);
                    } else {
                        self.emit_site(op::GetField, r, r, name);
                    }
                    has_this = called;
                }
                NodeKind::Index {
                    index, optional, ..
                } => {
                    if optional {
                        self.optional_jump(r);
                    }
                    if called {
                        self.emit_abc(op::Move, this_reg, r, 0);
                        let k = self.expr_any(index);
                        self.emit_abc(op::GetIndex, r, this_reg, k);
                    } else {
                        let k = self.expr_any(index);
                        self.emit_abc(op::GetIndex, r, r, k);
                    }
                    has_this = called;
                }
                NodeKind::Call {
                    arguments,
                    optional,
                    ..
                } => {
                    if !has_this {
                        self.emit_abc(op::LoadUndef, this_reg, 0, 0);
                    }
                    if optional {
                        self.optional_jump(r);
                    }
                    self.position(step);
                    let eval = direct_eval && first && !optional;
                    self.call_arguments(r, arguments, eval);
                    has_this = false;
                }
                NodeKind::TaggedTemplate { quasi, .. } => {
                    if !has_this {
                        self.emit_abc(op::LoadUndef, this_reg, 0, 0);
                    }
                    self.position(step);
                    self.tagged_arguments(r, quasi);
                    has_this = false;
                }
                _ => {}
            }
            first = false;
            self.release(mark);
        }
        if want_this && !has_this {
            self.emit_abc(op::LoadUndef, this_reg, 0, 0);
        }
    }

    /// A parenthesised callee: value into `r`, its `this` into `r + 1`.
    fn chain_inner(&mut self, node: NodeId, r: u8) {
        let mark = self.mark();
        if let NodeKind::OptionalChain { expr } = self.p.kind(node) {
            self.s.chains.push(Vec::new());
            self.chain_steps(expr, r, true);
            let jumps = self.s.chains.pop().unwrap_or_default();
            if !jumps.is_empty() {
                let done = self.jump();
                self.patch_all(jumps);
                self.emit_abc(op::LoadUndef, r, 0, 0);
                self.emit_abc(op::LoadUndef, r + 1, 0, 0);
                self.patch(done);
            }
        } else {
            self.chain_steps(node, r, true);
        }
        self.release(mark);
    }

    /// The call of the tag `R[r]` of a tagged template: the template
    /// object, then the values of the substitutions.
    fn tagged_arguments(&mut self, r: u8, quasi: NodeId) {
        let NodeKind::Template { parts } = self.p.kind(quasi) else {
            self.unsupported("this template");
            return;
        };
        let parts = self.p.list(parts).to_vec();
        let mut site = bytecode::TemplateSite::default();
        let mut substitutions = Vec::new();
        for part in parts {
            match self.p.kind(part) {
                NodeKind::TemplateElement { cooked, raw } => {
                    let cooked = match cooked {
                        Some(atom) => self.name(atom),
                        None => u32::MAX,
                    };
                    site.cooked.push(cooked);
                    let raw = self.name(raw);
                    site.raw.push(raw);
                }
                _ => substitutions.push(part),
            }
        }
        let index = self.s.templates.len();
        if index > usize::from(u16::MAX) || substitutions.len() > 100 {
            self.unsupported("this many tagged templates or substitutions in one function");
            return;
        }
        self.s.templates.push(site);
        let first = self.tmps(1 + substitutions.len() as u32);
        self.emit(bytecode::abx(op::GetTemplate, first, index as u16));
        for (i, &substitution) in substitutions.iter().enumerate() {
            self.expr(substitution, first + 1 + i as u8);
        }
        self.emit_abc(op::Call, r, 1 + substitutions.len() as u8, 0);
    }

    /// Evaluates the arguments above `r + 1` and emits the call of `R[r]`.
    fn call_arguments(&mut self, r: u8, arguments: crate::ast::NodeList, direct_eval: bool) {
        let arguments = self.p.list(arguments).to_vec();
        let has_spread = arguments
            .iter()
            .any(|&a| matches!(self.p.kind(a), NodeKind::Spread { .. }));
        if has_spread || arguments.len() > 100 {
            let list = self.tmp();
            self.spread_list(&arguments, list);
            self.emit_abc(op::CallSpread, r, 0, 0);
            return;
        }
        let first = self.tmps(arguments.len() as u32);
        for (i, &argument) in arguments.iter().enumerate() {
            self.expr(argument, first + i as u8);
        }
        if direct_eval {
            let pair = self.tmps(2);
            self.load_this(pair);
            self.load_new_target(pair + 1);
            self.emit_abc(op::CallEval, r, arguments.len() as u8, pair);
        } else {
            self.emit_abc(op::Call, r, arguments.len() as u8, 0);
        }
    }

    /// The `this` of the code being compiled, into `dst`.
    fn load_this(&mut self, dst: u8) {
        let unit = &self.a.funcs[self.s.unit as usize];
        let arrow = unit.flags.contains(crate::ast::FunctionFlags::ARROW);
        if !arrow {
            self.emit_abc(op::LoadThis, dst, 0, 0);
            return;
        }
        match self.captured(atoms::THIS) {
            Some(var) => self.var_read_to(var, false, dst),
            None => self.emit_abc(op::LoadGlobalThis, dst, 0, 0),
        }
    }

    fn load_new_target(&mut self, dst: u8) {
        let unit = &self.a.funcs[self.s.unit as usize];
        let arrow = unit.flags.contains(crate::ast::FunctionFlags::ARROW);
        if !arrow {
            self.emit_abc(op::LoadNewTarget, dst, 0, 0);
            return;
        }
        match self.captured(atoms::NEW) {
            Some(var) => self.var_read_to(var, false, dst),
            None => self.emit_abc(op::LoadUndef, dst, 0, 0),
        }
    }

    /// The captured `this` or `new.target` variable an arrow function sees.
    fn captured(&self, name: Atom) -> Option<u32> {
        let mut unit = self.s.unit;
        while unit != 0
            && self.a.funcs[unit as usize]
                .flags
                .contains(crate::ast::FunctionFlags::ARROW)
        {
            unit = self.a.funcs[unit as usize].parent;
        }
        let info = &self.a.funcs[unit as usize];
        let var = if name == atoms::THIS {
            info.this_var
        } else {
            info.new_target_var
        };
        (var != NONE).then_some(var)
    }

    /// Builds an array of the given arguments (with spreads) in `list`.
    fn spread_list(&mut self, arguments: &[NodeId], list: u8) {
        let capacity = arguments.len().min(u16::MAX as usize) as u16;
        self.emit(bytecode::abx(op::NewArray, list, capacity));
        for &argument in arguments {
            let mark = self.mark();
            match self.p.kind(argument) {
                NodeKind::Spread { argument } => {
                    let v = self.expr_any(argument);
                    self.emit_abc(op::ArraySpread, list, v, 0);
                }
                _ => {
                    let v = self.expr_any(argument);
                    self.emit_abc(op::ArrayPush, list, v, 0);
                }
            }
            self.release(mark);
        }
    }

    fn new_expression(&mut self, callee: NodeId, arguments: crate::ast::NodeList, dst: u8) {
        let on_top = u32::from(dst) + 1 == self.mark();
        let r = if on_top { dst } else { self.tmp() };
        let _this = self.tmp();
        self.expr(callee, r);
        let arguments = self.p.list(arguments).to_vec();
        let has_spread = arguments
            .iter()
            .any(|&a| matches!(self.p.kind(a), NodeKind::Spread { .. }));
        if has_spread || arguments.len() > 100 {
            let list = self.tmp();
            self.spread_list(&arguments, list);
            self.emit_abc(op::NewSpread, r, 0, 0);
        } else {
            let first = self.tmps(arguments.len() as u32);
            for (i, &argument) in arguments.iter().enumerate() {
                self.expr(argument, first + i as u8);
            }
            self.emit_abc(op::New, r, arguments.len() as u8, 0);
        }
        if r != dst {
            self.emit_abc(op::Move, dst, r, 0);
        }
    }

    // ----- references and assignment -----

    /// Would evaluating `node` leave every binding as it is? Then a name
    /// on the left of `=` need not be resolved before it.
    fn is_inert(&self, node: NodeId) -> bool {
        matches!(
            self.p.kind(self.strip_parens(node)),
            NodeKind::Number(_)
                | NodeKind::BigInt(_)
                | NodeKind::String(_)
                | NodeKind::Bool(_)
                | NodeKind::Null
                | NodeKind::Function(_)
                | NodeKind::Arrow(_)
                | NodeKind::This
        )
    }

    /// Evaluates the parts of an assignment target. `precise` resolves a
    /// name now rather than when it is used.
    pub(super) fn reference(&mut self, target: NodeId, precise: bool) -> Ref {
        let inner = self.strip_parens(target);
        match self.p.kind(inner) {
            NodeKind::Ident(atom) | NodeKind::BindingIdent(atom) => match self.a.res(inner) {
                Res::Var { id, check } => Ref::Var { id, check },
                Res::Global if !precise => Ref::Global {
                    name: self.name(atom),
                },
                _ => {
                    let name = self.name(atom);
                    let base = self.tmp();
                    self.emit_x(op::ResolveName, base, 0, 0, name);
                    Ref::Named { name, base }
                }
            },
            NodeKind::Member {
                object, property, ..
            } => {
                if matches!(self.p.kind(object), NodeKind::Super) {
                    self.unsupported("classes");
                    return Ref::Invalid;
                }
                let t = self.tmp();
                self.expr(object, t);
                Ref::Field {
                    object: t,
                    name: self.name(property),
                }
            }
            NodeKind::Index { object, index, .. } => {
                if matches!(self.p.kind(object), NodeKind::Super) {
                    self.unsupported("classes");
                    return Ref::Invalid;
                }
                let o = self.tmp();
                self.expr(object, o);
                let k = self.tmp();
                self.expr(index, k);
                Ref::Index { object: o, key: k }
            }
            NodeKind::Call { .. } => {
                // A call as an assignment target (allowed in sloppy code
                // for web compatibility): the call happens, then a
                // ReferenceError, before the right side is looked at.
                self.expr_discard(inner);
                self.emit_abc(op::ThrowRef, 0, 0, 0);
                Ref::Invalid
            }
            _ => {
                self.unsupported("this assignment target");
                Ref::Invalid
            }
        }
    }

    /// GetValue of a reference into `dst`.
    pub(super) fn ref_get(&mut self, r: Ref, dst: u8) {
        match r {
            Ref::Var { id, check } => self.var_read_to(id, check, dst),
            Ref::Global { name } => self.emit_x(op::GetGlobal, dst, 0, 0, name),
            Ref::Named { name, base } => self.emit_x(op::GetNameFrom, dst, base, 0, name),
            Ref::Field { object, name } => self.emit_site(op::GetField, dst, object, name),
            Ref::Index { object, key } => self.emit_abc(op::GetIndex, dst, object, key),
            Ref::Invalid => self.emit_abc(op::ThrowRef, 0, 0, 0),
        }
    }

    /// PutValue of `src` to a reference.
    pub(super) fn ref_put(&mut self, r: Ref, src: u8) {
        match r {
            Ref::Var { id, check } => {
                if self.var_assign_checks(id, check) {
                    self.var_write(id, src);
                }
            }
            Ref::Global { name } => self.emit_x(op::SetGlobal, src, 0, 0, name),
            Ref::Named { name, base } => self.emit_x(op::PutName, src, base, 0, name),
            Ref::Field { object, name } => self.emit_site(op::SetField, object, src, name),
            Ref::Index { object, key } => self.emit_abc(op::SetIndex, object, key, src),
            Ref::Invalid => self.emit_abc(op::ThrowRef, 0, 0, 0),
        }
    }

    /// A computed key is converted once, after the null check of its
    /// object, when the reference is both read and written.
    fn settle_key(&mut self, r: Ref) {
        if let Ref::Index { object, key } = r {
            self.emit_abc(op::RequireCoercible, object, 0, 0);
            self.emit_abc(op::ToPropertyKey, key, key, 0);
        }
    }

    /// The name hint for a function assigned to `target`.
    fn target_hint(&mut self, target: NodeId) -> u32 {
        match self.p.kind(target) {
            NodeKind::Ident(atom) => self.name(atom),
            _ => NONE,
        }
    }

    /// An assignment expression; returns the register holding its value.
    fn assign(&mut self, operator: AssignOp, target: NodeId, value: NodeId) -> u8 {
        match operator {
            AssignOp::Assign => self.assign_plain(target, value),
            AssignOp::And | AssignOp::Or | AssignOp::Coalesce => {
                let result = self.tmp();
                let r = self.reference(target, true);
                // The key is converted once, for the read and the write.
                self.settle_key(r);
                self.ref_get(r, result);
                let opcode = match operator {
                    AssignOp::And => op::JumpIfFalse,
                    AssignOp::Or => op::JumpIfTrue,
                    _ => op::JumpIfNotNullish,
                };
                let skip = self.jump_if(opcode, result);
                let hint = self.target_hint(target);
                self.expr_named(value, result, hint);
                self.ref_put(r, result);
                self.patch(skip);
                self.release(u32::from(result) + 1);
                result
            }
            _ => {
                let opcode = assign_opcode(operator);
                // A variable in a register is updated in place.
                let inner = self.strip_parens(target);
                if let NodeKind::Ident(_) = self.p.kind(inner)
                    && let Res::Var { id, check } = self.a.res(inner)
                    && self.a.vars[id as usize].storage == Storage::Register
                    && !matches!(
                        self.a.vars[id as usize].kind,
                        VarKind::Const | VarKind::FuncName
                    )
                {
                    let reg = self.var_read(id, check);
                    let mark = self.mark();
                    let left = if self.a.has_assign(value) {
                        let t = self.tmp();
                        self.emit_abc(op::Move, t, reg, 0);
                        t
                    } else {
                        reg
                    };
                    let v = self.expr_any(value);
                    self.emit_abc(opcode, reg, left, v);
                    self.release(mark);
                    return reg;
                }
                let result = self.tmp();
                let r = self.reference(target, true);
                self.settle_key(r);
                self.ref_get(r, result);
                let v = self.expr_any(value);
                self.emit_abc(opcode, result, result, v);
                self.ref_put(r, result);
                self.release(u32::from(result) + 1);
                result
            }
        }
    }

    /// Expression kinds that write their destination only at the very end,
    /// so a variable's register can be the destination even when the
    /// expression reads the variable.
    fn writes_last(&self, node: NodeId) -> bool {
        matches!(
            self.p.kind(node),
            NodeKind::Number(_)
                | NodeKind::BigInt(_)
                | NodeKind::String(_)
                | NodeKind::Bool(_)
                | NodeKind::Null
                | NodeKind::Ident(_)
                | NodeKind::This
                | NodeKind::Function(_)
                | NodeKind::Arrow(_)
                | NodeKind::Binary { .. }
                | NodeKind::Unary { .. }
                | NodeKind::Call { .. }
                | NodeKind::Member { .. }
                | NodeKind::Index { .. }
                | NodeKind::New { .. }
        )
    }

    fn assign_plain(&mut self, target: NodeId, value: NodeId) -> u8 {
        let inner = self.strip_parens(target);
        match self.p.kind(inner) {
            NodeKind::ArrayPattern { .. } | NodeKind::ObjectPattern { .. } => {
                let v = self.tmp();
                self.expr(value, v);
                self.bind_pattern(inner, v, BindMode::Assign);
                self.release(u32::from(v) + 1);
                v
            }
            NodeKind::Ident(atom) => {
                // Only an unparenthesised name names a function.
                let hint = if inner == target {
                    self.name(atom)
                } else {
                    NONE
                };
                match self.a.res(inner) {
                    Res::Var { id, check } => {
                        let var = &self.a.vars[id as usize];
                        let immutable = matches!(var.kind, VarKind::Const | VarKind::FuncName);
                        if var.storage == Storage::Register && !immutable && !check {
                            let reg = var.reg as u8;
                            if self.writes_last(value) {
                                self.expr_named(value, reg, hint);
                            } else {
                                let mark = self.mark();
                                let t = self.tmp();
                                self.expr_named(value, t, hint);
                                self.emit_abc(op::Move, reg, t, 0);
                                self.release(mark);
                            }
                            return reg;
                        }
                        let v = self.tmp();
                        self.expr_named(value, v, hint);
                        self.ref_put(Ref::Var { id, check }, v);
                        v
                    }
                    Res::Global if self.is_inert(value) => {
                        let v = self.tmp();
                        self.expr_named(value, v, hint);
                        let name = self.name(atom);
                        self.emit_x(op::SetGlobal, v, 0, 0, name);
                        v
                    }
                    _ => {
                        let v = self.tmp();
                        let r = self.reference(inner, true);
                        self.expr_named(value, v, hint);
                        self.ref_put(r, v);
                        self.release(u32::from(v) + 1);
                        v
                    }
                }
            }
            _ => {
                let v = self.tmp();
                let r = self.reference(inner, true);
                self.expr(value, v);
                self.ref_put(r, v);
                self.release(u32::from(v) + 1);
                v
            }
        }
    }

    /// `++x`, `x--` and so on. `dst` is where the value of the expression
    /// goes, if anyone wants it.
    fn update(&mut self, operator: UpdateOp, prefix: bool, argument: NodeId, dst: Option<u8>) {
        let step = if operator == UpdateOp::Increment {
            op::Inc
        } else {
            op::Dec
        };
        let inner = self.strip_parens(argument);
        if let NodeKind::Ident(_) = self.p.kind(inner)
            && let Res::Var { id, check } = self.a.res(inner)
            && self.a.vars[id as usize].storage == Storage::Register
            && !matches!(
                self.a.vars[id as usize].kind,
                VarKind::Const | VarKind::FuncName
            )
        {
            let reg = self.var_read(id, check);
            match dst {
                Some(dst) if !prefix => {
                    self.emit_abc(op::ToNumeric, dst, reg, 0);
                    self.emit_abc(step, reg, dst, 0);
                }
                Some(dst) => {
                    self.emit_abc(step, reg, reg, 0);
                    if dst != reg {
                        self.emit_abc(op::Move, dst, reg, 0);
                    }
                }
                None => self.emit_abc(step, reg, reg, 0),
            }
            return;
        }
        let mark = self.mark();
        let r = self.reference(inner, true);
        self.settle_key(r);
        let old = self.tmp();
        self.ref_get(r, old);
        self.emit_abc(op::ToNumeric, old, old, 0);
        let new = self.tmp();
        self.emit_abc(step, new, old, 0);
        self.ref_put(r, new);
        if let Some(dst) = dst {
            self.emit_abc(op::Move, dst, if prefix { new } else { old }, 0);
        }
        self.release(mark);
    }

    // ----- patterns -----

    /// Gives the leaves of a binding or assignment pattern their values
    /// from the value in `src`.
    pub(super) fn bind_pattern(&mut self, pattern: NodeId, src: u8, mode: BindMode) {
        if !self.enter() {
            return;
        }
        let mark = self.mark();
        match self.p.kind(pattern) {
            NodeKind::BindingIdent(atom) => match super::res_or_dynamic(self.a.res(pattern)) {
                Res::Var { id, .. } if mode != BindMode::Assign => self.var_write(id, src),
                Res::Var { id, check } => self.ref_put(Ref::Var { id, check }, src),
                Res::Global if mode == BindMode::Init => {
                    let name = self.name(atom);
                    self.emit_x(op::InitGlobal, src, 0, 0, name);
                }
                Res::Global => {
                    let name = self.name(atom);
                    self.emit_x(op::SetGlobal, src, 0, 0, name);
                }
                _ => {
                    let name = self.name(atom);
                    self.emit_x(op::SetName, src, 0, 0, name);
                }
            },
            NodeKind::WithDefault { target, default } => {
                let t = self.tmp();
                self.emit_abc(op::Move, t, src, 0);
                let skip = self.jump_if(op::JumpIfNotUndef, t);
                let hint = self.binding_name_hint(self.strip_parens(target));
                self.expr_named(default, t, hint);
                self.patch(skip);
                self.bind_pattern(target, t, mode);
            }
            NodeKind::ObjectPattern { properties } => {
                self.emit_abc(op::RequireCoercible, src, 0, 0);
                let properties = self.p.list(properties).to_vec();
                // With a rest element the keys taken so far are collected:
                // the rest object gets the others.
                let has_rest = properties
                    .iter()
                    .any(|&p| matches!(self.p.kind(p), NodeKind::Rest { .. }));
                let taken = if has_rest {
                    let taken = self.tmp();
                    self.emit(bytecode::abx(op::NewArray, taken, 0));
                    Some(taken)
                } else {
                    None
                };
                for property in properties {
                    let mark = self.mark();
                    match self.p.kind(property) {
                        NodeKind::Property { key, value, flags } => {
                            let t = self.tmp();
                            if let Some(taken) = taken
                                && !flags.computed
                                && let Some(name) = self.key_name(key)
                            {
                                let k = self.tmp();
                                self.load_name(k, name);
                                self.emit_abc(op::ArrayPush, taken, k, 0);
                                self.release(u32::from(k));
                            }
                            if flags.computed {
                                let k = self.tmp();
                                self.expr(key, k);
                                self.emit_abc(op::ToPropertyKey, k, k, 0);
                                if let Some(taken) = taken {
                                    self.emit_abc(op::ArrayPush, taken, k, 0);
                                }
                                // The target's reference is evaluated before
                                // the value is fetched.
                                self.bind_from(
                                    value,
                                    mode,
                                    |c, into| {
                                        c.emit_abc(op::GetIndex, into, src, k);
                                    },
                                    t,
                                );
                            } else if let Some(name) = self.key_name(key) {
                                if self.name_is_index(name) {
                                    let k = self.tmp();
                                    self.load_name(k, name);
                                    self.bind_from(
                                        value,
                                        mode,
                                        |c, into| {
                                            c.emit_abc(op::GetIndex, into, src, k);
                                        },
                                        t,
                                    );
                                } else {
                                    self.bind_from(
                                        value,
                                        mode,
                                        |c, into| {
                                            c.emit_site(op::GetField, into, src, name);
                                        },
                                        t,
                                    );
                                }
                            } else {
                                self.unsupported("this property key");
                            }
                        }
                        NodeKind::Rest { argument } => match taken {
                            // (Register 255 cannot be named in the operand.)
                            Some(taken) if taken < 255 => {
                                let t = self.tmp();
                                self.bind_from(
                                    argument,
                                    mode,
                                    |c, into| {
                                        c.emit_abc(op::NewObject, into, 0, 0);
                                        c.emit_abc(op::CopyDataProps, into, src, taken + 1);
                                    },
                                    t,
                                );
                            }
                            _ => {
                                self.unsupported("object rest properties in a very large function")
                            }
                        },
                        _ => self.unsupported("this pattern"),
                    }
                    self.release(mark);
                }
            }
            NodeKind::ArrayPattern { elements } => {
                let elements = self.p.list(elements).to_vec();
                self.array_pattern(&elements, src, mode);
            }
            NodeKind::Rest { argument } => self.bind_pattern(argument, src, mode),
            NodeKind::Elision => {}
            _ => {
                // An assignment target expression.
                let r = self.reference(pattern, true);
                self.ref_put(r, src);
            }
        }
        self.release(mark);
    }

    /// Binds one element of a pattern: evaluates the target's reference
    /// first (assignment patterns), then fetches the value with `fetch`
    /// into `t`, applies the default, and stores.
    fn bind_from(
        &mut self,
        element: NodeId,
        mode: BindMode,
        fetch: impl FnOnce(&mut Self, u8),
        t: u8,
    ) {
        let (target, default) = match self.p.kind(element) {
            NodeKind::WithDefault { target, default } => (target, Some(default)),
            _ => (element, None),
        };
        let is_pattern = matches!(
            self.p.kind(target),
            NodeKind::ObjectPattern { .. }
                | NodeKind::ArrayPattern { .. }
                | NodeKind::BindingIdent(_)
        );
        // In an assignment pattern the reference of a property or element
        // target is evaluated before the value is read.
        let early = if mode == BindMode::Assign && !is_pattern {
            Some(self.reference(target, true))
        } else {
            None
        };
        fetch(self, t);
        if let Some(default) = default {
            let skip = self.jump_if(op::JumpIfNotUndef, t);
            let hint = self.binding_name_hint(self.strip_parens(target));
            self.expr_named(default, t, hint);
            self.patch(skip);
        }
        match early {
            Some(r) => self.ref_put(r, t),
            None => self.bind_pattern(target, t, mode),
        }
    }

    fn array_pattern(&mut self, elements: &[NodeId], src: u8, mode: BindMode) {
        let record = self.tmp();
        self.emit_abc(op::GetIterator, record, src, 0);
        // An exception while binding closes the iterator.
        let env = self.tmp();
        self.emit_abc(op::SaveEnv, env, 0, 0);
        let caught = self.tmp();
        let start = self.pc();
        for &element in elements {
            let mark = self.mark();
            match self.p.kind(element) {
                NodeKind::Elision => {
                    let t = self.tmp();
                    let done = self.pc();
                    self.emit_x(op::IterNext, t, record, 0, 0);
                    self.patch(done);
                }
                NodeKind::Rest { argument } => {
                    let early = self.early_reference(argument, mode);
                    let list = self.tmp();
                    self.emit(bytecode::abx(op::NewArray, list, 0));
                    let t = self.tmp();
                    let top = self.pc();
                    self.emit_x(op::IterNext, t, record, 0, 0);
                    self.emit_abc(op::ArrayPush, list, t, 0);
                    self.emit_loop(top);
                    self.patch(top);
                    match early {
                        Some(r) => self.ref_put(r, list),
                        None => self.bind_pattern(argument, list, mode),
                    }
                }
                _ => {
                    let t = self.tmp();
                    self.bind_from(
                        element,
                        mode,
                        |c, into| {
                            let next = c.pc();
                            c.emit_x(op::IterNext, into, record, 0, 0);
                            let have = c.jump();
                            c.patch(next);
                            c.emit_abc(op::LoadUndef, into, 0, 0);
                            c.patch(have);
                        },
                        t,
                    );
                }
            }
            self.release(mark);
        }
        let end = self.pc();
        self.emit_abc(op::IterClose, record, 0, 0);
        let done = self.jump();
        let target = self.pc();
        self.emit_abc(op::RestoreEnv, env, 0, 0);
        self.emit_abc(op::IterClose, record, 1, 0);
        self.emit_abc(op::Throw, caught, 0, 0);
        self.patch(done);
        if end > start {
            self.s.handlers.push(bytecode::Handler {
                start: start as u32,
                end: end as u32,
                target: target as u32,
                reg: caught,
            });
        }
    }

    /// In an assignment pattern, the reference of a target that is not
    /// itself a pattern, evaluated ahead of the value.
    fn early_reference(&mut self, target: NodeId, mode: BindMode) -> Option<Ref> {
        let is_pattern = matches!(
            self.p.kind(target),
            NodeKind::ObjectPattern { .. }
                | NodeKind::ArrayPattern { .. }
                | NodeKind::BindingIdent(_)
        );
        if mode == BindMode::Assign && !is_pattern {
            Some(self.reference(target, true))
        } else {
            None
        }
    }
}
