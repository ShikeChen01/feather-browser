//! Statements, and the bookkeeping of `break`, `continue`, `return` and
//! `finally`.
//!
//! A `finally` block is compiled once. Every way into it stores a small
//! integer in a register first (0: fell off the end of the `try`, 1: an
//! exception, whose value is in a second register, 2 and up: a `return`,
//! `break` or `continue` on its way out); after the block a few compares
//! send control on.
//!
//! In scripts and eval code a register holds the completion value of the
//! statements executed so far (the value `eval` returns).

use super::scope::{Analysis, NONE, Res, Storage, VarKind};
use super::{BindMode, Compiler, Ctl, Exit};
use crate::ast::{NodeId, NodeKind, VarKind as DeclKind};
use crate::atom::Atom;
use crate::bytecode::{self, Handler, op};

impl Compiler<'_> {
    fn reset_completion(&mut self) {
        if let Some(c) = self.s.completion {
            self.emit_abc(op::LoadUndef, c, 0, 0);
        }
    }

    pub(super) fn stmt(&mut self, node: NodeId) {
        if !self.enter() {
            return;
        }
        let labels = std::mem::take(&mut self.s.pending_labels);
        let kind = self.p.kind(node);
        let takes_labels = matches!(
            kind,
            NodeKind::For { .. }
                | NodeKind::ForIn { .. }
                | NodeKind::ForOf { .. }
                | NodeKind::While { .. }
                | NodeKind::DoWhile { .. }
                | NodeKind::Switch { .. }
                | NodeKind::Labeled { .. }
        );
        if !labels.is_empty() && !takes_labels {
            // A labelled statement that is not a loop: `break label` leaves it.
            self.s.ctl.push(Ctl::Target {
                labels,
                is_loop: false,
                is_breakable: false,
                breaks: Vec::new(),
                continues: Vec::new(),
            });
            self.stmt_inner(node, Vec::new());
            if let Some(Ctl::Target { breaks, .. }) = self.s.ctl.pop() {
                self.patch_all(breaks);
            }
            return;
        }
        self.stmt_inner(node, labels);
    }

    fn stmt_inner(&mut self, node: NodeId, labels: Vec<Atom>) {
        self.position(node);
        let mark = self.mark();
        match self.p.kind(node) {
            NodeKind::VarDecl { kind, declarations } => {
                let declarations = self.p.list(declarations).to_vec();
                for declarator in declarations {
                    if let NodeKind::Declarator { target, init } = self.p.kind(declarator) {
                        self.declarator(kind, target, init);
                    }
                }
            }
            NodeKind::FunctionDecl(_) => {
                // Instantiated when its scope was entered. Annex B.3.3: in
                // a block of sloppy code the value is also copied to the
                // `var` of the same name, now.
                if let Some(&res) = self.a.annex_b.get(&(node.index() as u32)) {
                    self.annex_copy(node, res);
                }
            }
            NodeKind::ClassDecl { .. } => self.unsupported("classes"),
            NodeKind::Empty | NodeKind::Debugger => {}
            NodeKind::Block { body } => {
                let stmts = self.p.list(body).to_vec();
                match self.a.node_scope.get(&(node.index() as u32)).copied() {
                    Some(scope) => {
                        self.enter_scope(scope);
                        self.declare_functions(stmts.clone());
                        for stmt in stmts {
                            self.stmt(stmt);
                        }
                        self.exit_scope(scope, mark);
                    }
                    None => {
                        for stmt in stmts {
                            self.stmt(stmt);
                        }
                    }
                }
            }
            NodeKind::ExprStmt { expr, .. } => match self.s.completion {
                Some(c) => self.expr(expr, c),
                None => self.expr_discard(expr),
            },
            NodeKind::If {
                test,
                consequent,
                alternate,
            } => {
                let otherwise = self.jump_unless(test);
                self.reset_completion();
                self.stmt(consequent);
                match alternate {
                    Some(alternate) => {
                        let done = self.jump();
                        self.patch_all(otherwise);
                        self.reset_completion();
                        self.stmt(alternate);
                        self.patch(done);
                    }
                    None => {
                        if self.s.completion.is_some() {
                            let done = self.jump();
                            self.patch_all(otherwise);
                            self.reset_completion();
                            self.patch(done);
                        } else {
                            self.patch_all(otherwise);
                        }
                    }
                }
            }
            NodeKind::While { test, body } => {
                self.reset_completion();
                self.push_loop(labels);
                let start = self.pc();
                let exit = self.jump_unless(test);
                self.stmt(body);
                self.patch_continues();
                self.emit_loop(start);
                self.patch_all(exit);
                self.pop_target();
            }
            NodeKind::DoWhile { body, test } => {
                self.reset_completion();
                self.push_loop(labels);
                let start = self.pc();
                self.stmt(body);
                self.patch_continues();
                let exit = self.jump_unless(test);
                self.emit_loop(start);
                self.patch_all(exit);
                self.pop_target();
            }
            NodeKind::For { head, body } => self.for_statement(node, head, body, labels),
            NodeKind::ForIn { left, right, body } => {
                self.for_in_of(node, left, right, body, labels, false);
            }
            NodeKind::ForOf {
                left,
                right,
                body,
                is_await,
            } => {
                if is_await {
                    self.unsupported("for await");
                } else {
                    self.for_in_of(node, left, right, body, labels, true);
                }
            }
            NodeKind::Return { argument } => {
                let value = match argument {
                    Some(argument) => self.expr_any(argument),
                    None => {
                        let t = self.tmp();
                        self.emit_abc(op::LoadUndef, t, 0, 0);
                        t
                    }
                };
                let from = self.s.ctl.len();
                self.emit_exit(Exit::Return, from, value);
            }
            NodeKind::Break { label } => {
                if let Some(target) = self.find_target(label, false) {
                    let from = self.s.ctl.len();
                    self.emit_exit(Exit::Break(target), from, 0);
                }
            }
            NodeKind::Continue { label } => {
                if let Some(target) = self.find_target(label, true) {
                    let from = self.s.ctl.len();
                    self.emit_exit(Exit::Continue(target), from, 0);
                }
            }
            NodeKind::Throw { argument } => {
                let value = self.expr_any(argument);
                self.emit_abc(op::Throw, value, 0, 0);
            }
            NodeKind::Try {
                block,
                handler,
                finalizer,
            } => self.try_statement(block, handler, finalizer),
            NodeKind::Switch {
                discriminant,
                cases,
            } => self.switch_statement(node, discriminant, cases, labels),
            NodeKind::Labeled { label, body } => {
                let mut labels = labels;
                labels.push(label);
                self.s.pending_labels = labels;
                self.stmt(body);
                self.s.pending_labels.clear();
            }
            NodeKind::With { object, body } => {
                let value = self.expr_any(object);
                self.reset_completion();
                self.emit_abc(op::PushWith, value, 0, 0);
                self.s.ctl.push(Ctl::Env);
                let outer = self.s.scope;
                if let Some(&scope) = self.a.node_scope.get(&(node.index() as u32)) {
                    self.s.scope = scope;
                }
                self.stmt(body);
                self.s.scope = outer;
                self.s.ctl.pop();
                self.emit_abc(op::PopEnv, 0, 0, 0);
            }
            NodeKind::ImportDecl { .. }
            | NodeKind::ExportNamed { .. }
            | NodeKind::ExportAll { .. }
            | NodeKind::ExportDecl { .. }
            | NodeKind::ExportDefault { .. } => self.unsupported("modules"),
            _ => self.expr_discard(node),
        }
        self.release(mark);
    }

    /// Annex B.3.3: copies the block-level function to its `var`.
    fn annex_copy(&mut self, node: NodeId, res: Res) {
        let NodeKind::FunctionDecl(id) = self.p.kind(node) else {
            return;
        };
        let Some(atom) = self.p.function(id).name else {
            return;
        };
        let Some(block_var) = self.find_var(self.s.scope, atom) else {
            return;
        };
        let mark = self.mark();
        let value = self.var_read(block_var, false);
        match res {
            Res::Var { id, .. } => self.var_write(id, value),
            _ => {
                let name = self.name(atom);
                self.emit_x(op::DeclareVar, value, 3, 0, name);
            }
        }
        self.release(mark);
    }

    // ----- declarations -----

    fn declarator(&mut self, kind: DeclKind, target: NodeId, init: Option<NodeId>) {
        let mark = self.mark();
        let is_var = kind == DeclKind::Var;
        if matches!(kind, DeclKind::Using | DeclKind::AwaitUsing) {
            self.unsupported("explicit resource management");
        }
        if let NodeKind::BindingIdent(atom) = self.p.kind(target) {
            let hint = self.name(atom);
            let res = super::res_or_dynamic(self.a.res(target));
            match (res, init) {
                (_, None) if is_var => {}
                (Res::Var { id, .. }, init) => {
                    let var = &self.a.vars[id as usize];
                    let direct = var.storage == Storage::Register
                        && var.reg != NONE
                        && !matches!(var.kind, VarKind::FuncName);
                    let reg = var.reg as u8;
                    match init {
                        Some(init) if direct && self.writes_last_public(init) => {
                            self.expr_named(init, reg, hint);
                        }
                        Some(init) => {
                            let t = self.tmp();
                            self.expr_named(init, t, hint);
                            self.var_write(id, t);
                        }
                        None => {
                            let t = self.tmp();
                            self.emit_abc(op::LoadUndef, t, 0, 0);
                            self.var_write(id, t);
                        }
                    }
                }
                (Res::Global, init) if !is_var => {
                    let t = self.tmp();
                    match init {
                        Some(init) => self.expr_named(init, t, hint),
                        None => self.emit_abc(op::LoadUndef, t, 0, 0),
                    }
                    self.emit_x(op::InitGlobal, t, 0, 0, hint);
                }
                (_, Some(init)) => {
                    // `var x = v` assigns through an ordinary reference,
                    // resolved before `v` is evaluated.
                    let r = self.reference(target, true);
                    let t = self.tmp();
                    self.expr_named(init, t, hint);
                    self.ref_put(r, t);
                }
                (_, None) => {}
            }
        } else if let Some(init) = init {
            let t = self.tmp();
            self.expr(init, t);
            let mode = if is_var {
                BindMode::Var
            } else {
                BindMode::Init
            };
            self.bind_pattern(target, t, mode);
        }
        self.release(mark);
    }

    // ----- jumps out -----

    fn push_loop(&mut self, labels: Vec<Atom>) {
        self.s.ctl.push(Ctl::Target {
            labels,
            is_loop: true,
            is_breakable: true,
            breaks: Vec::new(),
            continues: Vec::new(),
        });
    }

    /// Makes the pending `continue`s of the innermost loop land here.
    fn patch_continues(&mut self) {
        let jumps = match self.s.ctl.last_mut() {
            Some(Ctl::Target { continues, .. }) => std::mem::take(continues),
            _ => Vec::new(),
        };
        self.patch_all(jumps);
    }

    /// Ends the innermost loop or switch: its `break`s land here.
    fn pop_target(&mut self) {
        if let Some(Ctl::Target { breaks, .. }) = self.s.ctl.pop() {
            self.patch_all(breaks);
        }
    }

    fn find_target(&self, label: Option<Atom>, is_continue: bool) -> Option<usize> {
        for (index, ctl) in self.s.ctl.iter().enumerate().rev() {
            if let Ctl::Target {
                labels,
                is_loop,
                is_breakable,
                ..
            } = ctl
            {
                let hit = match label {
                    None => {
                        if is_continue {
                            *is_loop
                        } else {
                            *is_breakable
                        }
                    }
                    Some(label) => labels.contains(&label) && (!is_continue || *is_loop),
                };
                if hit {
                    return Some(index);
                }
            }
        }
        None
    }

    /// Emits a `break`, `continue` or `return` from inside the control
    /// entries below index `from`. `value` is the register of a returned
    /// value.
    fn emit_exit(&mut self, exit: Exit, from: usize, value: u8) {
        let stop = match exit {
            Exit::Break(target) | Exit::Continue(target) => target + 1,
            Exit::Return => 0,
        };
        let mut index = from;
        while index > stop {
            index -= 1;
            match &mut self.s.ctl[index] {
                Ctl::Env => {
                    if !matches!(exit, Exit::Return) {
                        self.emit_abc(op::PopEnv, 0, 0, 0);
                    }
                }
                Ctl::Iterator { record } => {
                    let record = *record;
                    self.emit_abc(op::IterClose, record, 0, 0);
                }
                Ctl::Finally {
                    kind_reg,
                    value_reg,
                    exits,
                    ..
                } => {
                    let (kind_reg, value_reg) = (*kind_reg, *value_reg);
                    let same = |a: &Exit, b: &Exit| match (a, b) {
                        (Exit::Break(x), Exit::Break(y)) => x == y,
                        (Exit::Continue(x), Exit::Continue(y)) => x == y,
                        (Exit::Return, Exit::Return) => true,
                        _ => false,
                    };
                    let code = match exits.iter().find(|(_, e)| same(e, &exit)) {
                        Some((code, _)) => *code,
                        None => {
                            let code = exits.len() as i16 + 2;
                            exits.push((code, exit));
                            code
                        }
                    };
                    if matches!(exit, Exit::Return) && value != value_reg {
                        self.emit_abc(op::Move, value_reg, value, 0);
                    }
                    self.emit(bytecode::asbx(op::LoadInt, kind_reg, code));
                    let at = self.jump();
                    if let Ctl::Finally { entries, .. } = &mut self.s.ctl[index] {
                        entries.push(at);
                    }
                    // The finally block sends control on from there.
                    return;
                }
                Ctl::Target { .. } => {}
            }
        }
        match exit {
            Exit::Return => self.emit_abc(op::Return, value, 0, 0),
            Exit::Break(target) => {
                let at = self.jump();
                if let Some(Ctl::Target { breaks, .. }) = self.s.ctl.get_mut(target) {
                    breaks.push(at);
                }
            }
            Exit::Continue(target) => {
                let at = self.jump();
                if let Some(Ctl::Target { continues, .. }) = self.s.ctl.get_mut(target) {
                    continues.push(at);
                }
            }
        }
    }

    // ----- try -----

    fn try_statement(&mut self, block: NodeId, handler: Option<NodeId>, finalizer: Option<NodeId>) {
        self.reset_completion();
        let env = self.tmp();
        self.emit_abc(op::SaveEnv, env, 0, 0);
        let finally_regs = finalizer.map(|_| (self.tmp(), self.tmp()));
        let finally_index = self.s.ctl.len();
        if let Some((kind_reg, value_reg)) = finally_regs {
            self.s.ctl.push(Ctl::Finally {
                kind_reg,
                value_reg,
                entries: Vec::new(),
                exits: Vec::new(),
            });
        }
        let try_start = self.pc();
        self.stmt(block);
        let try_end = self.pc();
        let mut after = Vec::new();
        // Leaving the try block normally.
        self.leave_protected(finally_regs, finally_index, &mut after);

        if let Some(handler) = handler
            && let NodeKind::Catch { param, body } = self.p.kind(handler)
        {
            let caught = self.tmp();
            let target = self.pc();
            if try_end > try_start {
                self.s.handlers.push(Handler {
                    start: try_start as u32,
                    end: try_end as u32,
                    target: target as u32,
                    reg: caught,
                });
            }
            self.emit_abc(op::RestoreEnv, env, 0, 0);
            self.reset_completion();
            let mark = self.mark();
            match self.a.node_scope.get(&(handler.index() as u32)).copied() {
                Some(scope) => {
                    self.enter_scope(scope);
                    if let Some(param) = param {
                        self.bind_pattern(param, caught, BindMode::Init);
                    }
                    self.stmt(body);
                    self.exit_scope(scope, mark);
                }
                None => self.stmt(body),
            }
            if finally_regs.is_some() {
                self.leave_protected(finally_regs, finally_index, &mut after);
            }
        }

        if let (Some(finalizer), Some((kind_reg, value_reg))) = (finalizer, finally_regs) {
            let region_end = self.pc();
            let (entries, exits) = match self.s.ctl.pop() {
                Some(Ctl::Finally { entries, exits, .. }) => (entries, exits),
                _ => (Vec::new(), Vec::new()),
            };
            // An exception anywhere in the try or catch block.
            let throw_entry = self.pc();
            if region_end > try_start {
                self.s.handlers.push(Handler {
                    start: try_start as u32,
                    end: region_end as u32,
                    target: throw_entry as u32,
                    reg: value_reg,
                });
            }
            self.emit_abc(op::RestoreEnv, env, 0, 0);
            self.emit(bytecode::asbx(op::LoadInt, kind_reg, 1));
            self.patch_all(entries);
            // The finally block does not change the completion value
            // unless it ends abruptly.
            let saved = self.s.completion.map(|c| {
                let saved = self.tmp();
                self.emit_abc(op::Move, saved, c, 0);
                // A `break` out of the finally block completes the whole
                // statement with the block's own value, or undefined.
                self.emit_abc(op::LoadUndef, c, 0, 0);
                (c, saved)
            });
            self.stmt(finalizer);
            if let Some((c, saved)) = saved {
                self.emit_abc(op::Move, c, saved, 0);
            }
            // Where to now?
            let at = self.pc();
            self.emit_x(op::JumpIfInt, kind_reg, 1, 0, 0);
            let rethrow = at;
            let mut stubs = Vec::new();
            for (code, exit) in exits {
                let at = self.pc();
                self.emit_x(op::JumpIfInt, kind_reg, code as u8, 0, 0);
                stubs.push((at, exit));
            }
            after.push(self.jump());
            self.patch(rethrow);
            self.emit_abc(op::Throw, value_reg, 0, 0);
            for (at, exit) in stubs {
                self.patch(at);
                self.emit_exit(exit, finally_index, value_reg);
            }
        }
        self.patch_all(after);
    }

    /// The end of a try or catch block that completed normally: on to the
    /// finally block, or past the statement.
    fn leave_protected(
        &mut self,
        finally_regs: Option<(u8, u8)>,
        finally_index: usize,
        after: &mut Vec<usize>,
    ) {
        match finally_regs {
            Some((kind_reg, _)) => {
                self.emit(bytecode::asbx(op::LoadInt, kind_reg, 0));
                let at = self.jump();
                if let Some(Ctl::Finally { entries, .. }) = self.s.ctl.get_mut(finally_index) {
                    entries.push(at);
                }
            }
            None => after.push(self.jump()),
        }
    }

    // ----- switch -----

    fn switch_statement(
        &mut self,
        node: NodeId,
        discriminant: NodeId,
        cases: crate::ast::NodeList,
        labels: Vec<Atom>,
    ) {
        let cases = self.p.list(cases).to_vec();
        let value = self.tmp();
        self.expr(discriminant, value);
        self.reset_completion();
        let mark = self.mark();
        let scope = self.a.node_scope.get(&(node.index() as u32)).copied();
        if let Some(scope) = scope {
            self.enter_scope(scope);
        }
        let mut all = Vec::new();
        for &case in &cases {
            if let NodeKind::Case { body, .. } = self.p.kind(case) {
                all.extend_from_slice(self.p.list(body));
            }
        }
        self.declare_functions(all);
        self.s.ctl.push(Ctl::Target {
            labels,
            is_loop: false,
            is_breakable: true,
            breaks: Vec::new(),
            continues: Vec::new(),
        });
        let mut entries = Vec::with_capacity(cases.len());
        let mut default = None;
        for (index, &case) in cases.iter().enumerate() {
            if let NodeKind::Case { test, .. } = self.p.kind(case) {
                match test {
                    Some(test) => {
                        let mark = self.mark();
                        let t = self.expr_any(test);
                        let eq = self.tmp();
                        self.emit_abc(op::StrictEq, eq, value, t);
                        entries.push(Some(self.jump_if(op::JumpIfTrue, eq)));
                        self.release(mark);
                    }
                    None => {
                        default = Some(index);
                        entries.push(None);
                    }
                }
            }
        }
        let no_match = self.jump();
        let mut default_patched = false;
        for (index, &case) in cases.iter().enumerate() {
            if let Some(Some(at)) = entries.get(index) {
                self.patch(*at);
            }
            if default == Some(index) {
                self.patch(no_match);
                default_patched = true;
            }
            if let NodeKind::Case { body, .. } = self.p.kind(case) {
                let stmts = self.p.list(body).to_vec();
                for stmt in stmts {
                    self.stmt(stmt);
                }
            }
        }
        if !default_patched {
            self.patch(no_match);
        }
        self.pop_target();
        if let Some(scope) = scope {
            self.exit_scope(scope, mark);
        }
    }

    // ----- loops -----

    fn for_statement(&mut self, node: NodeId, head: NodeId, body: NodeId, labels: Vec<Atom>) {
        let NodeKind::ForHead { init, test, update } = self.p.kind(head) else {
            return;
        };
        let mark = self.mark();
        let scope = self.a.node_scope.get(&(node.index() as u32)).copied();
        let per_iteration = scope.is_some_and(|s| self.a.scopes[s as usize].has_env);
        if let Some(scope) = scope {
            self.enter_scope(scope);
        }
        if let Some(init) = init {
            if matches!(self.p.kind(init), NodeKind::VarDecl { .. }) {
                self.stmt(init);
            } else {
                self.expr_discard(init);
            }
        }
        self.reset_completion();
        if per_iteration {
            // A fresh copy of the loop variables for each iteration, so
            // that closures made in different iterations do not share them.
            self.emit_abc(op::CloneEnv, 0, 0, 0);
        }
        self.push_loop(labels);
        let start = self.pc();
        let exit = match test {
            Some(test) => self.jump_unless(test),
            None => Vec::new(),
        };
        self.stmt(body);
        self.patch_continues();
        if per_iteration {
            self.emit_abc(op::CloneEnv, 0, 0, 0);
        }
        if let Some(update) = update {
            self.expr_discard(update);
        }
        self.emit_loop(start);
        self.patch_all(exit);
        self.pop_target();
        match scope {
            Some(scope) => self.exit_scope(scope, mark),
            None => self.release(mark),
        }
    }

    fn for_in_of(
        &mut self,
        node: NodeId,
        left: NodeId,
        right: NodeId,
        body: NodeId,
        labels: Vec<Atom>,
        is_of: bool,
    ) {
        let mark = self.mark();
        let outer = self.s.scope;
        let scope = self.a.node_scope.get(&(node.index() as u32)).copied();
        let has_env = scope.is_some_and(|s| self.a.scopes[s as usize].has_env);
        // The declaration, if `left` is one.
        let declaration = match self.p.kind(left) {
            NodeKind::VarDecl { kind, declarations } => self
                .p
                .list(declarations)
                .first()
                .and_then(|&d| match self.p.kind(d) {
                    NodeKind::Declarator { target, init } => Some((kind, target, init)),
                    _ => None,
                }),
            _ => None,
        };
        // The loop's names exist, dead, while the right side is evaluated.
        if let Some(scope) = scope {
            self.s.scope = scope;
            if has_env {
                self.emit_push_env(scope);
            }
            self.allocate_registers(scope);
        }
        if let Some((DeclKind::Var, target, Some(init))) = declaration {
            // Annex B.3.5: `for (var x = 1 in o)`.
            self.declarator(DeclKind::Var, target, Some(init));
        }
        let subject = self.tmp();
        self.expr(right, subject);
        if has_env {
            self.emit_abc(op::PopEnv, 0, 0, 0);
        }
        self.reset_completion();

        let state = self.tmp();
        let (env, caught) = if is_of {
            self.emit_abc(op::GetIterator, state, subject, 0);
            let env = self.tmp();
            self.emit_abc(op::SaveEnv, env, 0, 0);
            self.s.ctl.push(Ctl::Iterator { record: state });
            (env, self.tmp())
        } else {
            self.emit_abc(op::ForInPrep, state, subject, 0);
            (0, 0)
        };
        self.push_loop(labels);
        let start = self.pc();
        let value = self.tmp();
        let next = self.pc();
        self.emit_x(
            if is_of { op::IterNext } else { op::ForInNext },
            value,
            state,
            0,
            0,
        );
        let body_start = self.pc();
        if has_env && let Some(scope) = scope {
            self.emit_push_env(scope);
            self.s.ctl.push(Ctl::Env);
        }
        match declaration {
            Some((kind, target, _)) => {
                let mode = if kind == DeclKind::Var {
                    BindMode::Var
                } else {
                    BindMode::Init
                };
                self.bind_pattern(target, value, mode);
            }
            None => self.bind_pattern(left, value, BindMode::Assign),
        }
        self.stmt(body);
        if has_env {
            self.s.ctl.pop();
            self.emit_abc(op::PopEnv, 0, 0, 0);
        }
        let body_end = self.pc();
        self.patch_continues();
        self.emit_loop(start);
        if is_of {
            // An exception in the body closes the iterator and goes on.
            let over = self.jump();
            let target = self.pc();
            self.emit_abc(op::RestoreEnv, env, 0, 0);
            self.emit_abc(op::IterClose, state, 1, 0);
            self.emit_abc(op::Throw, caught, 0, 0);
            self.patch(over);
            if body_end > body_start {
                self.s.handlers.push(Handler {
                    start: body_start as u32,
                    end: body_end as u32,
                    target: target as u32,
                    reg: caught,
                });
            }
            // `break` lands here and closes the iterator; when the
            // iterator is exhausted the close does nothing.
            self.pop_target();
            self.s.ctl.pop();
            self.patch(next);
            self.emit_abc(op::IterClose, state, 0, 0);
        } else {
            self.patch(next);
            self.pop_target();
        }
        self.s.scope = outer;
        self.release(mark);
    }

    /// See `Compiler::writes_last`.
    fn writes_last_public(&self, node: NodeId) -> bool {
        matches!(
            self.p.kind(node),
            NodeKind::Number(_)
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

    #[allow(dead_code)]
    fn unit_of(&self, id: crate::ast::FuncId) -> u32 {
        Analysis::unit(id)
    }
}
