//! Statements and declarations (ECMA-262 clause 14, Annex B.3).

use super::expr::FnKind;
use super::pattern::BindMode;
use super::scope::SC_SIMPLE_CATCH;
use super::{ForInit, LabelKind, PResult, Parser, Refs};
use crate::ast::{NodeId, NodeKind, Span, VarKind};
use crate::atom::atoms;
use crate::token::TokenKind;

/// The syntactic position of a statement, which decides what declarations
/// it may be.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum StmtCtx {
    /// An item of a statement list: anything goes.
    List,
    /// The body of an `if` or `else`.
    If,
    /// The body of a labelled statement that is itself a list item.
    Label,
    /// The body of a loop or `with`, or of a labelled statement inside one.
    Single,
}

impl Parser<'_> {
    pub(crate) fn parse_statement(&mut self, ctx: StmtCtx) -> PResult<NodeId> {
        self.enter()?;
        let result = self.parse_statement_inner(ctx);
        self.leave();
        result
    }

    fn parse_statement_inner(&mut self, ctx: StmtCtx) -> PResult<NodeId> {
        use TokenKind::*;
        let start = self.tok.start;
        match self.tok.kind {
            LBrace => self.parse_block(),
            Semi => {
                self.advance();
                Ok(self.node(NodeKind::Empty, start, self.prev_end))
            }
            Var => {
                self.advance();
                let decl = self.parse_var_declarations(VarKind::Var, start, false)?;
                self.semicolon()?;
                Ok(decl)
            }
            Const => {
                if ctx != StmtCtx::List {
                    return self.fail(
                        self.tok_span(),
                        "Lexical declarations are not allowed in a single-statement context",
                    );
                }
                self.advance();
                let decl = self.parse_var_declarations(VarKind::Const, start, false)?;
                self.semicolon()?;
                Ok(decl)
            }
            Function => {
                let kind = match ctx {
                    StmtCtx::List => FnKind::Declaration,
                    StmtCtx::If | StmtCtx::Label if !self.strict => FnKind::Restricted,
                    _ => {
                        return self.fail(
                            self.tok_span(),
                            "Function declarations are only allowed at the top level or inside a block",
                        );
                    }
                };
                self.advance();
                self.parse_function(start, kind, false)
            }
            Class => {
                if ctx != StmtCtx::List {
                    return self.fail(
                        self.tok_span(),
                        "Class declarations are not allowed in a single-statement context",
                    );
                }
                self.parse_class(true, false)
            }
            If => self.parse_if(),
            For => self.parse_for(),
            While => {
                self.advance();
                self.expect(LParen)?;
                let test = self.parse_expression(ForInit::No)?;
                self.expect(RParen)?;
                self.push_loop_label(LabelKind::Loop);
                let body = self.parse_statement(StmtCtx::Single)?;
                self.labels.pop();
                Ok(self.node(NodeKind::While { test, body }, start, self.prev_end))
            }
            Do => {
                self.advance();
                self.push_loop_label(LabelKind::Loop);
                let body = self.parse_statement(StmtCtx::Single)?;
                self.labels.pop();
                self.expect(While)?;
                self.expect(LParen)?;
                let test = self.parse_expression(ForInit::No)?;
                self.expect(RParen)?;
                // The semicolon after do-while is always optional.
                self.eat(Semi);
                Ok(self.node(NodeKind::DoWhile { body, test }, start, self.prev_end))
            }
            Return => {
                if !self.in_function() {
                    return self.fail(self.tok_span(), "'return' is only valid inside a function");
                }
                self.advance();
                let mut argument = None;
                if !self.eat(Semi) && !self.can_insert_semicolon() {
                    argument = Some(self.parse_expression(ForInit::No)?);
                    self.semicolon()?;
                }
                Ok(self.node(NodeKind::Return { argument }, start, self.prev_end))
            }
            Break | Continue => {
                let is_break = self.at(Break);
                self.advance();
                let mut label = None;
                if !self.eat(Semi) && !self.can_insert_semicolon() {
                    label = Some(self.label_token()?);
                    self.advance();
                    self.semicolon()?;
                }
                if !self.has_jump_target(label, is_break) {
                    let message = match (is_break, label) {
                        (true, None) => "'break' must be inside a loop or switch".to_string(),
                        (false, None) => "'continue' must be inside a loop".to_string(),
                        (true, Some(name)) => format!("Undefined label '{}'", self.atom_text(name)),
                        (false, Some(name)) => format!(
                            "'{}' does not label an enclosing loop",
                            self.atom_text(name)
                        ),
                    };
                    return self.fail(Span::new(start, self.prev_end), message);
                }
                let kind = if is_break {
                    NodeKind::Break { label }
                } else {
                    NodeKind::Continue { label }
                };
                Ok(self.node(kind, start, self.prev_end))
            }
            Throw => {
                self.advance();
                if self.tok.newline_before() {
                    return self.fail(self.tok_span(), "A line break is not allowed after 'throw'");
                }
                let argument = self.parse_expression(ForInit::No)?;
                self.semicolon()?;
                Ok(self.node(NodeKind::Throw { argument }, start, self.prev_end))
            }
            Try => self.parse_try(),
            Switch => self.parse_switch(),
            With => {
                if self.strict {
                    return self.fail(self.tok_span(), "'with' is not allowed in strict mode");
                }
                self.advance();
                self.expect(LParen)?;
                let object = self.parse_expression(ForInit::No)?;
                self.expect(RParen)?;
                let body = self.parse_statement(StmtCtx::Single)?;
                Ok(self.node(NodeKind::With { object, body }, start, self.prev_end))
            }
            Debugger => {
                self.advance();
                self.semicolon()?;
                Ok(self.node(NodeKind::Debugger, start, self.prev_end))
            }
            Import => {
                let next = self.peek();
                if matches!(next.kind, LParen | Dot) {
                    return self.parse_expression_statement(ctx);
                }
                if !(self.is_module && ctx == StmtCtx::List && self.at_top_level()) {
                    return self.fail(
                        self.tok_span(),
                        "'import' declarations are only allowed at the top level of a module",
                    );
                }
                self.parse_import_declaration()
            }
            Export => {
                if !(self.is_module && ctx == StmtCtx::List && self.at_top_level()) {
                    return self.fail(
                        self.tok_span(),
                        "'export' is only allowed at the top level of a module",
                    );
                }
                self.parse_export_declaration()
            }
            Ident => {
                if self.is_contextual(atoms::LET) && self.is_let_declaration(ctx) {
                    if ctx != StmtCtx::List {
                        return self.fail(
                            self.tok_span(),
                            "Lexical declarations are not allowed in a single-statement context",
                        );
                    }
                    self.advance();
                    let decl = self.parse_var_declarations(VarKind::Let, start, false)?;
                    self.semicolon()?;
                    return Ok(decl);
                }
                if let Some(kind) = self.at_using_declaration(false) {
                    if ctx != StmtCtx::List {
                        return self.fail(
                            self.tok_span(),
                            "Lexical declarations are not allowed in a single-statement context",
                        );
                    }
                    if !self.is_module && self.at_top_level() {
                        return self.fail(
                            self.tok_span(),
                            "'using' declarations are not allowed at the top level of a script",
                        );
                    }
                    self.advance();
                    if kind == VarKind::AwaitUsing {
                        self.advance();
                    }
                    let decl = self.parse_var_declarations(kind, start, false)?;
                    self.semicolon()?;
                    return Ok(decl);
                }
                // `arguments` is the one name that may label a statement
                // where it may not be referenced (a class field initializer
                // or static block), so it cannot go through the expression.
                if self.tok.atom == atoms::ARGUMENTS && self.peek().kind == Colon {
                    self.advance();
                    return self.parse_labeled(start, atoms::ARGUMENTS, ctx);
                }
                if self.is_contextual(atoms::ASYNC) {
                    let next = self.peek();
                    if next.kind == Function && !next.newline_before() {
                        if ctx != StmtCtx::List {
                            return self.fail(
                                self.tok_span(),
                                "Async functions can only be declared at the top level or inside a block",
                            );
                        }
                        self.advance();
                        self.advance();
                        return self.parse_function(start, FnKind::Declaration, true);
                    }
                }
                self.parse_expression_statement(ctx)
            }
            _ => self.parse_expression_statement(ctx),
        }
    }

    /// Does `let` at the current token start a lexical declaration?
    pub(crate) fn is_let_declaration(&mut self, ctx: StmtCtx) -> bool {
        let next = self.peek();
        match next.kind {
            // `let [` can never start an expression statement.
            TokenKind::LBracket => true,
            _ if ctx != StmtCtx::List => false,
            TokenKind::LBrace | TokenKind::Ident | TokenKind::EscapedKeyword => true,
            _ => false,
        }
    }

    /// Does the current token start a `using` or `await using` declaration
    /// (14.3.1)? `using` must be followed on the same line by a binding
    /// identifier, and `await using` likewise where `await` is an operator.
    ///
    /// In a `for` head `using of` starts a declaration only before `=`
    /// (`for (using of = r;;)`); otherwise `using` is an identifier there and
    /// `of` the keyword of a for-of loop (`[lookahead != using of]`, 14.7.5).
    pub(crate) fn at_using_declaration(&mut self, for_head: bool) -> Option<VarKind> {
        use TokenKind::{EscapedKeyword, Ident};
        if self.is_contextual(atoms::USING) {
            let (next, third) = self.peek2();
            if next.newline_before() || !matches!(next.kind, Ident | EscapedKeyword) {
                return None;
            }
            if for_head
                && next.kind == Ident
                && next.atom == atoms::OF
                && !next.escaped()
                && third.kind != TokenKind::Eq
            {
                return None;
            }
            return Some(VarKind::Using);
        }
        if self.is_contextual(atoms::AWAIT) && self.can_await() {
            let (next, third) = self.peek2();
            if next.kind == Ident
                && next.atom == atoms::USING
                && !next.escaped()
                && !next.newline_before()
                && matches!(third.kind, Ident | EscapedKeyword)
                && !third.newline_before()
            {
                return Some(VarKind::AwaitUsing);
            }
        }
        None
    }

    /// An expression statement, or a labelled statement if the expression
    /// turns out to be an identifier followed by `:`.
    fn parse_expression_statement(&mut self, ctx: StmtCtx) -> PResult<NodeId> {
        let start = self.tok.start;
        let starts_with_ident = self.tok.kind == TokenKind::Ident;
        let expr = self.parse_expression(ForInit::No)?;
        if starts_with_ident
            && self.at(TokenKind::Colon)
            && let NodeKind::Ident(label) = self.kind(expr)
        {
            return self.parse_labeled(start, label, ctx);
        }
        self.semicolon()?;
        Ok(self.node(
            NodeKind::ExprStmt {
                expr,
                directive: false,
            },
            start,
            self.prev_end,
        ))
    }

    fn parse_labeled(
        &mut self,
        start: u32,
        label: crate::atom::Atom,
        ctx: StmtCtx,
    ) -> PResult<NodeId> {
        if self.find_label(label) {
            let message = format!("Label '{}' is already declared", self.atom_text(label));
            return self.fail(Span::new(start, self.prev_end), message);
        }
        self.advance();
        let kind = match self.tok.kind {
            TokenKind::For | TokenKind::While | TokenKind::Do => LabelKind::Loop,
            TokenKind::Switch => LabelKind::Switch,
            _ => LabelKind::Plain,
        };
        self.push_label(label, start, kind);
        let body_ctx = match ctx {
            StmtCtx::List | StmtCtx::Label => StmtCtx::Label,
            StmtCtx::If | StmtCtx::Single => StmtCtx::Single,
        };
        let body = self.parse_statement(body_ctx)?;
        self.labels.pop();
        Ok(self.node(NodeKind::Labeled { label, body }, start, self.prev_end))
    }

    /// `{ StatementList }` with its own scope.
    pub(crate) fn parse_block(&mut self) -> PResult<NodeId> {
        self.enter_scope(0);
        let block = self.parse_block_in_current_scope()?;
        self.exit_scope();
        Ok(block)
    }

    fn parse_block_in_current_scope(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        self.expect(TokenKind::LBrace)?;
        let mark = self.scratch.len();
        while !self.at(TokenKind::RBrace) {
            if self.at(TokenKind::Eof) {
                return self.unexpected();
            }
            let stmt = self.parse_statement(StmtCtx::List)?;
            self.scratch.push(stmt);
        }
        self.advance();
        let body = self.finish_list(mark);
        Ok(self.node(NodeKind::Block { body }, start, self.prev_end))
    }

    /// The declarators after `var`, `let` or `const` (already consumed).
    /// In a `for` head a declarator directly before `in` or `of` may lack an
    /// initializer; the caller validates the rest.
    fn parse_var_declarations(
        &mut self,
        kind: VarKind,
        start: u32,
        for_head: bool,
    ) -> PResult<NodeId> {
        let mode = if kind == VarKind::Var {
            BindMode::Var
        } else {
            BindMode::Lexical
        };
        let is_using = matches!(kind, VarKind::Using | VarKind::AwaitUsing);
        let mark = self.scratch.len();
        loop {
            let decl_start = self.tok.start;
            // `using` binds plain identifiers only (BindingList[~Pattern]).
            let target = if is_using {
                self.parse_binding_ident(mode)?
            } else {
                self.parse_binding_target(mode)?
            };
            let mut init = None;
            if self.eat(TokenKind::Eq) {
                init =
                    Some(self.parse_assign(if for_head { ForInit::Yes } else { ForInit::No })?);
            } else if !(for_head && (self.at(TokenKind::In) || self.is_contextual(atoms::OF))) {
                if kind == VarKind::Const {
                    return self.fail(
                        self.span(target),
                        "Missing initializer in const declaration",
                    );
                }
                if is_using {
                    return self.fail(
                        self.span(target),
                        "Missing initializer in using declaration",
                    );
                }
                if !matches!(self.kind(target), NodeKind::BindingIdent(_)) {
                    return self.fail(
                        self.span(target),
                        "Missing initializer in destructuring declaration",
                    );
                }
            }
            let declarator = self.node(
                NodeKind::Declarator { target, init },
                decl_start,
                self.prev_end,
            );
            self.scratch.push(declarator);
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        let declarations = self.finish_list(mark);
        Ok(self.node(
            NodeKind::VarDecl { kind, declarations },
            start,
            self.prev_end,
        ))
    }

    fn parse_if(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        self.advance();
        self.expect(TokenKind::LParen)?;
        let test = self.parse_expression(ForInit::No)?;
        self.expect(TokenKind::RParen)?;
        let consequent = self.parse_if_body()?;
        let alternate = if self.eat(TokenKind::Else) {
            Some(self.parse_if_body()?)
        } else {
            None
        };
        Ok(self.node(
            NodeKind::If {
                test,
                consequent,
                alternate,
            },
            start,
            self.prev_end,
        ))
    }

    /// The body of an `if` or `else`. Annex B.3.3: in sloppy code a function
    /// declaration here behaves as if it were wrapped in a block, and the
    /// tree says so.
    fn parse_if_body(&mut self) -> PResult<NodeId> {
        if self.at(TokenKind::Function) && !self.strict {
            let start = self.tok.start;
            self.enter_scope(0);
            let function = self.parse_statement(StmtCtx::If)?;
            self.exit_scope();
            let mark = self.scratch.len();
            self.scratch.push(function);
            let body = self.finish_list(mark);
            return Ok(self.node(NodeKind::Block { body }, start, self.prev_end));
        }
        self.parse_statement(StmtCtx::If)
    }

    fn parse_for(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        self.advance();
        let mut is_await = false;
        if self.is_contextual(atoms::AWAIT) {
            if !self.can_await() {
                return self.fail(
                    self.tok_span(),
                    "'for await' is only valid in async functions and modules",
                );
            }
            self.advance();
            is_await = true;
        }
        self.expect(TokenKind::LParen)?;
        self.enter_scope(0);
        self.push_loop_label(LabelKind::Loop);
        let result = self.parse_for_rest(start, is_await)?;
        self.labels.pop();
        self.exit_scope();
        Ok(result)
    }

    fn parse_for_rest(&mut self, start: u32, is_await: bool) -> PResult<NodeId> {
        use TokenKind::*;
        if self.at(Semi) {
            if is_await {
                return self.unexpected();
            }
            return self.parse_for_classic(start, None);
        }
        let init_start = self.tok.start;
        let is_let = self.is_contextual(atoms::LET) && self.is_let_declaration(StmtCtx::List);
        let decl_kind = match self.tok.kind {
            Var => Some(VarKind::Var),
            Const => Some(VarKind::Const),
            Ident if is_let => Some(VarKind::Let),
            Ident => self.at_using_declaration(true),
            _ => None,
        };
        if let Some(kind) = decl_kind {
            self.advance();
            if kind == VarKind::AwaitUsing {
                self.advance();
            }
            let decl = self.parse_var_declarations(kind, init_start, true)?;
            let is_of = self.is_contextual(atoms::OF);
            if !is_of && self.at(In) && matches!(kind, VarKind::Using | VarKind::AwaitUsing) {
                return self.fail(
                    self.span(decl),
                    "A 'using' declaration is not allowed in a for-in loop",
                );
            }
            if is_of || self.at(In) {
                let NodeKind::VarDecl { declarations, .. } = self.kind(decl) else {
                    return self.unexpected();
                };
                if self.list_len(declarations) != 1 {
                    return self.fail(
                        self.span(decl),
                        "A for-in or for-of loop must declare exactly one binding",
                    );
                }
                let declarator = self.list_get(declarations, 0);
                if let NodeKind::Declarator {
                    target,
                    init: Some(init),
                } = self.kind(declarator)
                {
                    // Annex B.3.5: `for (var x = init in obj)` in sloppy code.
                    let allowed = !is_of
                        && kind == VarKind::Var
                        && !self.strict
                        && matches!(self.kind(target), NodeKind::BindingIdent(_));
                    if !allowed {
                        return self.fail(
                            self.span(init),
                            "A for-in or for-of loop variable cannot have an initializer",
                        );
                    }
                }
                return self.parse_for_in_of(start, decl, is_of, is_await);
            }
            if is_await {
                return self.unexpected();
            }
            return self.parse_for_classic(start, Some(decl));
        }

        let starts_with_let = self.is_contextual(atoms::LET);
        let starts_with_async = self.is_contextual(atoms::ASYNC);
        let mut refs = Refs::default();
        let fi = if is_await {
            ForInit::Await
        } else {
            ForInit::Yes
        };
        let init = self.parse_expression_cover(fi, &mut refs)?;
        let is_of = self.is_contextual(atoms::OF);
        if is_of || self.at(In) {
            if is_of {
                if starts_with_let {
                    return self.fail(
                        self.span(init),
                        "The left-hand side of a for-of loop cannot start with 'let'",
                    );
                }
                let is_async_ident =
                    matches!(self.kind(init), NodeKind::Ident(name) if name == atoms::ASYNC);
                if !is_await && starts_with_async && is_async_ident {
                    return self.fail(
                        self.span(init),
                        "The left-hand side of a for-of loop cannot be 'async'",
                    );
                }
            }
            if !self.is_web_compat_target(init) {
                self.convert_to_assign_target(init, false)?;
            }
            return self.parse_for_in_of(start, init, is_of, is_await);
        }
        self.check_refs(&refs)?;
        if is_await {
            return self.unexpected();
        }
        self.parse_for_classic(start, Some(init))
    }

    fn parse_for_classic(&mut self, start: u32, init: Option<NodeId>) -> PResult<NodeId> {
        use TokenKind::*;
        let head_start = init.map_or(self.tok.start, |id| self.span(id).start);
        self.expect(Semi)?;
        let test = if self.at(Semi) {
            None
        } else {
            Some(self.parse_expression(ForInit::No)?)
        };
        self.expect(Semi)?;
        let update = if self.at(RParen) {
            None
        } else {
            Some(self.parse_expression(ForInit::No)?)
        };
        let head = self.node(
            NodeKind::ForHead { init, test, update },
            head_start,
            self.prev_end,
        );
        self.expect(RParen)?;
        let body = self.parse_statement(StmtCtx::Single)?;
        Ok(self.node(NodeKind::For { head, body }, start, self.prev_end))
    }

    fn parse_for_in_of(
        &mut self,
        start: u32,
        left: NodeId,
        is_of: bool,
        is_await: bool,
    ) -> PResult<NodeId> {
        if is_await && !is_of {
            return self.fail(self.tok_span(), "'for await' requires 'of'");
        }
        self.advance();
        let right = if is_of {
            self.parse_assign(ForInit::No)?
        } else {
            self.parse_expression(ForInit::No)?
        };
        self.expect(TokenKind::RParen)?;
        let body = self.parse_statement(StmtCtx::Single)?;
        let kind = if is_of {
            NodeKind::ForOf {
                left,
                right,
                body,
                is_await,
            }
        } else {
            NodeKind::ForIn { left, right, body }
        };
        Ok(self.node(kind, start, self.prev_end))
    }

    fn parse_try(&mut self) -> PResult<NodeId> {
        use TokenKind::*;
        let start = self.tok.start;
        self.advance();
        let block = self.parse_block()?;
        let mut handler = None;
        if self.at(Catch) {
            let catch_start = self.tok.start;
            self.advance();
            let mut param = None;
            if self.eat(LParen) {
                // The parameter and the block's declarations share one scope.
                let simple = matches!(self.tok.kind, Ident | EscapedKeyword);
                self.enter_scope(if simple { SC_SIMPLE_CATCH } else { 0 });
                let mode = if simple {
                    BindMode::SimpleCatch
                } else {
                    BindMode::Catch
                };
                param = Some(self.parse_binding_target(mode)?);
                self.expect(RParen)?;
            } else {
                self.enter_scope(0);
            }
            let body = self.parse_block_in_current_scope()?;
            self.exit_scope();
            handler = Some(self.node(NodeKind::Catch { param, body }, catch_start, self.prev_end));
        }
        let finalizer = if self.eat(Finally) {
            Some(self.parse_block()?)
        } else {
            None
        };
        if handler.is_none() && finalizer.is_none() {
            return self.fail(
                self.tok_span(),
                "'try' must be followed by 'catch' or 'finally'",
            );
        }
        Ok(self.node(
            NodeKind::Try {
                block,
                handler,
                finalizer,
            },
            start,
            self.prev_end,
        ))
    }

    fn parse_switch(&mut self) -> PResult<NodeId> {
        use TokenKind::*;
        let start = self.tok.start;
        self.advance();
        self.expect(LParen)?;
        let discriminant = self.parse_expression(ForInit::No)?;
        self.expect(RParen)?;
        self.expect(LBrace)?;
        self.push_loop_label(LabelKind::Switch);
        self.enter_scope(0);
        let mark = self.scratch.len();
        let mut saw_default = false;
        while !self.at(RBrace) {
            let case_start = self.tok.start;
            let test = if self.eat(Case) {
                Some(self.parse_expression(ForInit::No)?)
            } else if self.at(Default) {
                if saw_default {
                    return self.fail(
                        self.tok_span(),
                        "A switch can have only one 'default' clause",
                    );
                }
                saw_default = true;
                self.advance();
                None
            } else {
                return self.unexpected();
            };
            self.expect(Colon)?;
            let body_mark = self.scratch.len();
            while !matches!(self.tok.kind, Case | Default | RBrace | Eof) {
                // 14.12.1: ContainsUsing of a clause's StatementList is an error.
                if self.at(Ident) && self.at_using_declaration(false).is_some() {
                    return self.fail(
                        self.tok_span(),
                        "'using' declarations are not allowed directly in a case clause",
                    );
                }
                let stmt = self.parse_statement(StmtCtx::List)?;
                self.scratch.push(stmt);
            }
            let body = self.finish_list(body_mark);
            let case = self.node(NodeKind::Case { test, body }, case_start, self.prev_end);
            self.scratch.push(case);
        }
        self.advance();
        self.exit_scope();
        self.labels.pop();
        let cases = self.finish_list(mark);
        Ok(self.node(
            NodeKind::Switch {
                discriminant,
                cases,
            },
            start,
            self.prev_end,
        ))
    }
}
