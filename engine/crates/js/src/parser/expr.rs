//! Expressions (ECMA-262 clause 13).

use super::pattern::BindMode;
use super::scope::{SC_ARROW, SC_SUPER, function_scope_flags};
use super::stmt::StmtCtx;
use super::{ForInit, PResult, Parser, Refs};
use crate::DynamicFunctionKind;
use crate::ast::{
    AssignOp, BinaryOp, FunctionData, FunctionFlags, LogicalOp, NodeId, NodeKind, NodeList,
    PropFlags, PropKind, Span, UnaryOp, UpdateOp,
};
use crate::atom::{Atom, atoms};
use crate::token::TokenKind;

/// Saved per-function parser state; see `enter_function`.
pub(crate) struct FnState {
    yield_pos: Option<u32>,
    await_pos: Option<u32>,
    await_ident_pos: Option<u32>,
    dup_param: Option<Span>,
    label_base: usize,
    strict: bool,
}

/// Where a `function` keyword was met.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FnKind {
    Declaration,
    /// Declaration as the body of an `if` or labelled statement
    /// (Annex B.3.1, B.3.3): plain functions only.
    Restricted,
    /// `export default function`, whose name is optional.
    DefaultExport,
    Expression,
}

const PREC_AND: u8 = 2;

fn binary_precedence(kind: TokenKind, fi: ForInit) -> u8 {
    use TokenKind::*;
    match kind {
        QuestionQuestion | PipePipe => 1,
        AmpAmp => PREC_AND,
        Pipe => 3,
        Caret => 4,
        Amp => 5,
        EqEq | NotEq | EqEqEq | NotEqEq => 6,
        Lt | Gt | LtEq | GtEq | Instanceof => 7,
        In => {
            if fi == ForInit::No {
                7
            } else {
                0
            }
        }
        Shl | Shr | UShr => 8,
        Plus | Minus => 9,
        Star | Slash | Percent => 10,
        _ => 0,
    }
}

fn binary_op(kind: TokenKind) -> BinaryOp {
    use TokenKind::*;
    match kind {
        EqEq => BinaryOp::Eq,
        NotEq => BinaryOp::NotEq,
        EqEqEq => BinaryOp::StrictEq,
        NotEqEq => BinaryOp::StrictNotEq,
        Lt => BinaryOp::Lt,
        LtEq => BinaryOp::LtEq,
        Gt => BinaryOp::Gt,
        GtEq => BinaryOp::GtEq,
        Shl => BinaryOp::Shl,
        Shr => BinaryOp::Shr,
        UShr => BinaryOp::UShr,
        Plus => BinaryOp::Add,
        Minus => BinaryOp::Sub,
        Star => BinaryOp::Mul,
        Slash => BinaryOp::Div,
        Percent => BinaryOp::Rem,
        Pipe => BinaryOp::BitOr,
        Caret => BinaryOp::BitXor,
        Amp => BinaryOp::BitAnd,
        In => BinaryOp::In,
        _ => BinaryOp::Instanceof,
    }
}

fn assign_op(kind: TokenKind) -> AssignOp {
    use TokenKind::*;
    match kind {
        PlusEq => AssignOp::Add,
        MinusEq => AssignOp::Sub,
        StarEq => AssignOp::Mul,
        SlashEq => AssignOp::Div,
        PercentEq => AssignOp::Rem,
        StarStarEq => AssignOp::Exp,
        ShlEq => AssignOp::Shl,
        ShrEq => AssignOp::Shr,
        UShrEq => AssignOp::UShr,
        PipeEq => AssignOp::BitOr,
        CaretEq => AssignOp::BitXor,
        AmpEq => AssignOp::BitAnd,
        AmpAmpEq => AssignOp::And,
        PipePipeEq => AssignOp::Or,
        QuestionQuestionEq => AssignOp::Coalesce,
        _ => AssignOp::Assign,
    }
}

/// Can this token start a property name (in an object literal or class)?
pub(crate) fn is_property_key_start(kind: TokenKind) -> bool {
    kind.is_identifier_name()
        || matches!(
            kind,
            TokenKind::String
                | TokenKind::Number
                | TokenKind::BigInt
                | TokenKind::LBracket
                | TokenKind::PrivateName
        )
}

impl Parser<'_> {
    pub(crate) fn check_refs(&mut self, refs: &Refs) -> PResult<()> {
        if let Some(pos) = refs.shorthand_assign {
            return self.fail_at(
                pos,
                "Shorthand property initializers are only valid in destructuring patterns",
            );
        }
        if let Some(pos) = refs.double_proto {
            return self.fail_at(
                pos,
                "Duplicate __proto__ fields are not allowed in object literals",
            );
        }
        Ok(())
    }

    #[inline]
    fn is_arrow(&self, id: NodeId) -> bool {
        matches!(self.kind(id), NodeKind::Arrow(_))
    }

    /// Expression: one or more AssignmentExpressions separated by commas.
    pub(crate) fn parse_expression(&mut self, fi: ForInit) -> PResult<NodeId> {
        let mut refs = Refs::default();
        let expr = self.parse_expression_cover(fi, &mut refs)?;
        self.check_refs(&refs)?;
        Ok(expr)
    }

    pub(crate) fn parse_expression_cover(
        &mut self,
        fi: ForInit,
        refs: &mut Refs,
    ) -> PResult<NodeId> {
        let start = self.tok.start;
        let first = self.parse_assign_cover(fi, refs)?;
        if !self.at(TokenKind::Comma) {
            return Ok(first);
        }
        let mark = self.scratch.len();
        self.scratch.push(first);
        while self.eat(TokenKind::Comma) {
            let next = self.parse_assign_cover(fi, refs)?;
            self.scratch.push(next);
        }
        let expressions = self.finish_list(mark);
        Ok(self.node(NodeKind::Sequence { expressions }, start, self.prev_end))
    }

    /// AssignmentExpression that must be an expression.
    pub(crate) fn parse_assign(&mut self, fi: ForInit) -> PResult<NodeId> {
        let mut refs = Refs::default();
        let expr = self.parse_assign_cover(fi, &mut refs)?;
        self.check_refs(&refs)?;
        Ok(expr)
    }

    /// AssignmentExpression that may yet turn out to be a pattern; errors
    /// that depend on the answer are left in `refs`.
    pub(crate) fn parse_assign_cover(&mut self, fi: ForInit, refs: &mut Refs) -> PResult<NodeId> {
        self.enter()?;
        let result = self.parse_assign_inner(fi, refs);
        self.leave();
        result
    }

    fn parse_assign_inner(&mut self, fi: ForInit, refs: &mut Refs) -> PResult<NodeId> {
        if self.is_contextual(atoms::YIELD) && self.in_generator() {
            return self.parse_yield(fi);
        }
        let earlier = std::mem::take(refs);
        let start = self.tok.start;
        if matches!(self.tok.kind, TokenKind::LParen | TokenKind::Ident) {
            self.potential_arrow_at = Some(start);
            self.potential_arrow_in_for_await = fi == ForInit::Await;
        }
        let left = self.parse_conditional(fi, refs)?;
        if self.is_arrow(left) {
            refs.merge_earlier(earlier);
            return Ok(left);
        }
        if self.tok.kind.is_assign_op() {
            let op = assign_op(self.tok.kind);
            let is_logical = matches!(op, AssignOp::And | AssignOp::Or | AssignOp::Coalesce);
            if !is_logical && self.is_web_compat_target(left) {
                // Annex B.3.9: a ReferenceError at run time, not an early error.
            } else if op == AssignOp::Assign {
                // The left side is a pattern after all: its pending cover
                // errors are void.
                self.convert_to_assign_target(left, false)?;
                *refs = Refs::default();
            } else {
                self.check_refs(refs)?;
                self.check_simple_target(left)?;
            }
            self.advance();
            let value = self.parse_assign(fi)?;
            refs.merge_earlier(earlier);
            return Ok(self.node(
                NodeKind::Assign {
                    op,
                    target: left,
                    value,
                },
                start,
                self.prev_end,
            ));
        }
        refs.merge_earlier(earlier);
        Ok(left)
    }

    fn parse_yield(&mut self, fi: ForInit) -> PResult<NodeId> {
        let start = self.tok.start;
        if self.yield_pos.is_none() {
            self.yield_pos = Some(start);
        }
        self.advance();
        let mut delegate = false;
        let mut argument = None;
        let no_argument = self.at(TokenKind::Semi)
            || self.can_insert_semicolon()
            || (!self.at(TokenKind::Star) && !self.tok.kind.starts_expression());
        if !no_argument {
            delegate = self.eat(TokenKind::Star);
            argument = Some(self.parse_assign(fi)?);
        }
        Ok(self.node(NodeKind::Yield { argument, delegate }, start, self.prev_end))
    }

    fn parse_conditional(&mut self, fi: ForInit, refs: &mut Refs) -> PResult<NodeId> {
        let start = self.tok.start;
        let test = self.parse_binary(fi, refs)?;
        if self.is_arrow(test) || !self.at(TokenKind::Question) {
            return Ok(test);
        }
        self.check_refs(refs)?;
        self.advance();
        let consequent = self.parse_assign(ForInit::No)?;
        self.expect(TokenKind::Colon)?;
        let alternate = self.parse_assign(fi)?;
        Ok(self.node(
            NodeKind::Conditional {
                test,
                consequent,
                alternate,
            },
            start,
            self.prev_end,
        ))
    }

    fn parse_binary(&mut self, fi: ForInit, refs: &mut Refs) -> PResult<NodeId> {
        let start = self.tok.start;
        let left = self.parse_unary(fi, refs, false, false)?;
        if self.is_arrow(left) || binary_precedence(self.tok.kind, fi) == 0 {
            return Ok(left);
        }
        self.check_refs(refs)?;
        self.parse_binary_rest(left, start, 0, fi)
    }

    /// Precedence climbing. Left-associative chains are built in a loop, so
    /// `a + b + c + ...` does not recurse; the recursion on the right operand
    /// is bounded by the number of precedence levels.
    fn parse_binary_rest(
        &mut self,
        mut left: NodeId,
        left_start: u32,
        min_prec: u8,
        fi: ForInit,
    ) -> PResult<NodeId> {
        loop {
            let op_kind = self.tok.kind;
            let prec = binary_precedence(op_kind, fi);
            if prec == 0 || prec <= min_prec {
                return Ok(left);
            }
            let is_logical = matches!(op_kind, TokenKind::AmpAmp | TokenKind::PipePipe);
            let is_coalesce = op_kind == TokenKind::QuestionQuestion;
            self.advance();
            let right_start = self.tok.start;
            let mut operand_refs = Refs::default();
            let operand = self.parse_unary(fi, &mut operand_refs, false, false)?;
            self.check_refs(&operand_refs)?;
            // `??` takes operands that bind tighter than `&&`, so that mixing
            // it with `||` or `&&` is caught below.
            let right = self.parse_binary_rest(
                operand,
                right_start,
                if is_coalesce { PREC_AND } else { prec },
                fi,
            )?;
            left = self.build_binary(left, right, op_kind, left_start)?;
            if (is_logical && self.at(TokenKind::QuestionQuestion))
                || (is_coalesce && matches!(self.tok.kind, TokenKind::AmpAmp | TokenKind::PipePipe))
            {
                return self.fail(
                    self.tok_span(),
                    "Cannot mix '??' with '||' or '&&' without parentheses",
                );
            }
        }
    }

    fn build_binary(
        &mut self,
        left: NodeId,
        right: NodeId,
        op: TokenKind,
        start: u32,
    ) -> PResult<NodeId> {
        if matches!(self.kind(right), NodeKind::PrivateName(_)) {
            return self.fail(
                self.span(right),
                "A private name can only be the left operand of 'in'",
            );
        }
        let end = self.prev_end;
        let kind = match (self.kind(left), op) {
            (NodeKind::PrivateName(name), TokenKind::In) => NodeKind::PrivateIn {
                name,
                object: right,
            },
            (NodeKind::PrivateName(_), _) => {
                return self.fail(
                    self.span(left),
                    "A private name can only be the left operand of 'in'",
                );
            }
            (_, TokenKind::AmpAmp) => NodeKind::Logical {
                op: LogicalOp::And,
                left,
                right,
            },
            (_, TokenKind::PipePipe) => NodeKind::Logical {
                op: LogicalOp::Or,
                left,
                right,
            },
            (_, TokenKind::QuestionQuestion) => NodeKind::Logical {
                op: LogicalOp::Coalesce,
                left,
                right,
            },
            _ => NodeKind::Binary {
                op: binary_op(op),
                left,
                right,
            },
        };
        Ok(self.node(kind, start, end))
    }

    /// UnaryExpression, UpdateExpression and `**`.
    ///
    /// `saw_unary`: this is the operand of a unary operator, so `**` may not
    /// follow. `inc_dec`: this is the operand of prefix `++`/`--`, which
    /// leaves `**` to its caller.
    pub(crate) fn parse_unary(
        &mut self,
        fi: ForInit,
        refs: &mut Refs,
        saw_unary: bool,
        inc_dec: bool,
    ) -> PResult<NodeId> {
        self.enter()?;
        let result = self.parse_unary_inner(fi, refs, saw_unary, inc_dec);
        self.leave();
        result
    }

    fn parse_unary_inner(
        &mut self,
        fi: ForInit,
        refs: &mut Refs,
        mut saw_unary: bool,
        inc_dec: bool,
    ) -> PResult<NodeId> {
        use TokenKind::*;
        let start = self.tok.start;
        let expr;
        if self.is_contextual(atoms::AWAIT) && self.can_await() {
            expr = self.parse_await(fi)?;
            saw_unary = true;
        } else if matches!(self.tok.kind, PlusPlus | MinusMinus) {
            let op = if self.at(PlusPlus) {
                UpdateOp::Increment
            } else {
                UpdateOp::Decrement
            };
            self.advance();
            let mut operand_refs = Refs::default();
            let argument = self.parse_unary(fi, &mut operand_refs, true, true)?;
            self.check_refs(&operand_refs)?;
            if !self.is_web_compat_target(argument) {
                self.check_simple_target(argument)?;
            }
            expr = self.node(
                NodeKind::Update {
                    op,
                    prefix: true,
                    argument,
                },
                start,
                self.prev_end,
            );
        } else if matches!(
            self.tok.kind,
            Bang | Tilde | Plus | Minus | Typeof | Void | Delete
        ) {
            let op = match self.tok.kind {
                Bang => UnaryOp::Not,
                Tilde => UnaryOp::BitNot,
                Plus => UnaryOp::Plus,
                Minus => UnaryOp::Minus,
                Typeof => UnaryOp::Typeof,
                Void => UnaryOp::Void,
                _ => UnaryOp::Delete,
            };
            self.advance();
            let mut operand_refs = Refs::default();
            let argument = self.parse_unary(fi, &mut operand_refs, true, false)?;
            self.check_refs(&operand_refs)?;
            if op == UnaryOp::Delete {
                let mut inner = self.strip_parens(argument);
                if self.strict && matches!(self.kind(inner), NodeKind::Ident(_)) {
                    return self.fail(
                        self.span(argument),
                        "Cannot delete a variable in strict mode",
                    );
                }
                if let NodeKind::OptionalChain { expr } = self.kind(inner) {
                    inner = self.strip_parens(expr);
                }
                if matches!(self.kind(inner), NodeKind::PrivateMember { .. }) {
                    return self.fail(self.span(argument), "Private fields cannot be deleted");
                }
            }
            expr = self.node(NodeKind::Unary { op, argument }, start, self.prev_end);
            saw_unary = true;
        } else if !saw_unary && self.at(PrivateName) {
            // `#name in object`
            if fi != ForInit::No || self.private_scopes.is_empty() {
                return self.unexpected();
            }
            let name = self.tok.atom;
            let span = self.tok_span();
            self.use_private_name(name, span)?;
            self.advance();
            expr = self.node(NodeKind::PrivateName(name), span.start, span.end);
            if !self.at(In) {
                return self.unexpected();
            }
        } else {
            let operand = self.parse_subscripts(fi, refs)?;
            if self.is_arrow(operand) {
                return Ok(operand);
            }
            if matches!(self.tok.kind, PlusPlus | MinusMinus) && !self.tok.newline_before() {
                self.check_refs(refs)?;
                if !self.is_web_compat_target(operand) {
                    self.check_simple_target(operand)?;
                }
                let op = if self.at(PlusPlus) {
                    UpdateOp::Increment
                } else {
                    UpdateOp::Decrement
                };
                self.advance();
                expr = self.node(
                    NodeKind::Update {
                        op,
                        prefix: false,
                        argument: operand,
                    },
                    start,
                    self.prev_end,
                );
            } else {
                expr = operand;
            }
        }
        if !inc_dec && self.at(StarStar) {
            if saw_unary {
                return self.fail(
                    self.tok_span(),
                    "Unary operator used immediately before '**'; parenthesize the left operand",
                );
            }
            self.check_refs(refs)?;
            self.advance();
            let mut operand_refs = Refs::default();
            let right = self.parse_unary(fi, &mut operand_refs, false, false)?;
            self.check_refs(&operand_refs)?;
            if matches!(self.kind(right), NodeKind::PrivateName(_)) {
                return self.fail(
                    self.span(right),
                    "A private name can only be the left operand of 'in'",
                );
            }
            return Ok(self.node(
                NodeKind::Binary {
                    op: BinaryOp::Exp,
                    left: expr,
                    right,
                },
                start,
                self.prev_end,
            ));
        }
        Ok(expr)
    }

    fn parse_await(&mut self, fi: ForInit) -> PResult<NodeId> {
        let start = self.tok.start;
        if self.await_pos.is_none() {
            self.await_pos = Some(start);
        }
        self.advance();
        let mut operand_refs = Refs::default();
        let argument = self.parse_unary(fi, &mut operand_refs, true, false)?;
        self.check_refs(&operand_refs)?;
        Ok(self.node(NodeKind::Await { argument }, start, self.prev_end))
    }

    /// LeftHandSideExpression: a primary expression followed by member
    /// accesses, calls, optional chains and tagged templates.
    pub(crate) fn parse_subscripts(&mut self, fi: ForInit, refs: &mut Refs) -> PResult<NodeId> {
        use TokenKind::*;
        self.enter()?;
        let start = self.tok.start;
        let atom = self.parse_primary(fi, refs, false)?;
        let result = if self.is_arrow(atom) {
            atom
        } else {
            if matches!(
                self.tok.kind,
                Dot | QuestionDot | LBracket | LParen | NoSubstTemplate | TemplateHead
            ) {
                // A literal that is subscripted is certainly not a pattern.
                self.check_refs(refs)?;
            }
            self.parse_subscript_chain(atom, start, false, fi)?
        };
        self.leave();
        Ok(result)
    }

    fn parse_subscript_chain(
        &mut self,
        mut base: NodeId,
        start: u32,
        no_calls: bool,
        fi: ForInit,
    ) -> PResult<NodeId> {
        use TokenKind::*;
        let mut maybe_async_arrow = !no_calls
            && self.at(LParen)
            && !self.tok.newline_before()
            && self.potential_arrow_at == Some(start)
            && matches!(self.kind(base), NodeKind::Ident(name) if name == atoms::ASYNC)
            && self.span(base).len() == 5
            && self.span(base).end == self.prev_end;
        let mut in_chain = false;
        loop {
            match self.tok.kind {
                QuestionDot => {
                    if no_calls {
                        return self.fail(
                            self.tok_span(),
                            "Optional chaining cannot appear in the callee of 'new'",
                        );
                    }
                    self.advance();
                    in_chain = true;
                    match self.tok.kind {
                        LParen => {
                            let arguments = self.parse_arguments()?;
                            base = self.node(
                                NodeKind::Call {
                                    callee: base,
                                    arguments,
                                    optional: true,
                                },
                                start,
                                self.prev_end,
                            );
                        }
                        LBracket => {
                            self.advance();
                            let index = self.parse_expression(ForInit::No)?;
                            self.expect(RBracket)?;
                            base = self.node(
                                NodeKind::Index {
                                    object: base,
                                    index,
                                    optional: true,
                                },
                                start,
                                self.prev_end,
                            );
                        }
                        NoSubstTemplate | TemplateHead => {
                            return self.fail(
                                self.tok_span(),
                                "Optional chaining cannot appear in the tag of a tagged template",
                            );
                        }
                        _ => base = self.parse_member_name(base, start, true)?,
                    }
                }
                Dot => {
                    self.advance();
                    base = self.parse_member_name(base, start, false)?;
                }
                LBracket => {
                    self.advance();
                    let index = self.parse_expression(ForInit::No)?;
                    self.expect(RBracket)?;
                    base = self.node(
                        NodeKind::Index {
                            object: base,
                            index,
                            optional: false,
                        },
                        start,
                        self.prev_end,
                    );
                }
                LParen if !no_calls => {
                    if maybe_async_arrow {
                        let old_yield = self.yield_pos.take();
                        let old_await = self.await_pos.take();
                        let old_await_ident = self.await_ident_pos.take();
                        let mut refs = Refs::default();
                        let (mark, spread_comma) = self.parse_argument_items(Some(&mut refs))?;
                        if self.at(Arrow) && !self.tok.newline_before() {
                            self.check_await_yield_in_params()?;
                            if let Some(pos) = self.await_ident_pos {
                                return self.fail_at(
                                    pos,
                                    "Cannot use 'await' as an identifier in an async function",
                                );
                            }
                            if spread_comma {
                                return self.fail(
                                    self.tok_span(),
                                    "A rest parameter must be last in a parameter list",
                                );
                            }
                            self.yield_pos = old_yield;
                            self.await_pos = old_await;
                            self.await_ident_pos = old_await_ident;
                            return self.parse_arrow(start, mark, true, fi);
                        }
                        self.check_refs(&refs)?;
                        self.yield_pos = old_yield.or(self.yield_pos);
                        self.await_pos = old_await.or(self.await_pos);
                        self.await_ident_pos = old_await_ident.or(self.await_ident_pos);
                        let arguments = self.finish_list(mark);
                        base = self.node(
                            NodeKind::Call {
                                callee: base,
                                arguments,
                                optional: false,
                            },
                            start,
                            self.prev_end,
                        );
                    } else {
                        if matches!(self.kind(base), NodeKind::Ident(name) if name == atoms::EVAL) {
                            self.mark_direct_eval();
                        }
                        let arguments = self.parse_arguments()?;
                        base = self.node(
                            NodeKind::Call {
                                callee: base,
                                arguments,
                                optional: false,
                            },
                            start,
                            self.prev_end,
                        );
                    }
                }
                NoSubstTemplate | TemplateHead => {
                    if in_chain {
                        return self.fail(
                            self.tok_span(),
                            "Optional chaining cannot appear in the tag of a tagged template",
                        );
                    }
                    let quasi = self.parse_template(true)?;
                    base = self.node(
                        NodeKind::TaggedTemplate { tag: base, quasi },
                        start,
                        self.prev_end,
                    );
                }
                _ => break,
            }
            maybe_async_arrow = false;
        }
        if in_chain {
            base = self.node(NodeKind::OptionalChain { expr: base }, start, self.prev_end);
        }
        Ok(base)
    }

    /// The name after `.` or `?.`: an IdentifierName or a private name.
    fn parse_member_name(&mut self, object: NodeId, start: u32, optional: bool) -> PResult<NodeId> {
        let tok = self.tok;
        if tok.kind == TokenKind::PrivateName {
            if matches!(self.kind(object), NodeKind::Super) {
                return self.fail(
                    self.tok_span(),
                    "Private names cannot be accessed on 'super'",
                );
            }
            self.use_private_name(tok.atom, self.tok_span())?;
            self.advance();
            return Ok(self.node(
                NodeKind::PrivateMember {
                    object,
                    name: tok.atom,
                    optional,
                },
                start,
                self.prev_end,
            ));
        }
        if !tok.kind.is_identifier_name() {
            return self.unexpected();
        }
        self.advance();
        Ok(self.node(
            NodeKind::Member {
                object,
                property: tok.atom,
                optional,
            },
            start,
            self.prev_end,
        ))
    }

    /// `( arguments )` of a call or `new`.
    fn parse_arguments(&mut self) -> PResult<NodeList> {
        let (mark, _) = self.parse_argument_items(None)?;
        Ok(self.finish_list(mark))
    }

    /// Parses `( arguments )`, leaving the argument nodes on the scratch
    /// stack above the returned mark. Also reports whether a spread argument
    /// was followed by a comma. With `refs`, the arguments are parsed as a
    /// cover for async arrow parameters.
    fn parse_argument_items(&mut self, mut refs: Option<&mut Refs>) -> PResult<(usize, bool)> {
        self.expect(TokenKind::LParen)?;
        let mark = self.scratch.len();
        let mut spread_comma = false;
        while !self.at(TokenKind::RParen) {
            let start = self.tok.start;
            let is_spread = self.eat(TokenKind::Ellipsis);
            let value = match refs.as_deref_mut() {
                Some(refs) => self.parse_assign_cover(ForInit::No, refs)?,
                None => self.parse_assign(ForInit::No)?,
            };
            let item = if is_spread {
                self.node(NodeKind::Spread { argument: value }, start, self.prev_end)
            } else {
                value
            };
            self.scratch.push(item);
            if !self.at(TokenKind::RParen) {
                self.expect(TokenKind::Comma)?;
                spread_comma |= is_spread;
            }
        }
        self.advance();
        Ok((mark, spread_comma))
    }

    fn check_await_yield_in_params(&mut self) -> PResult<()> {
        if let Some(pos) = self.yield_pos {
            return self.fail_at(
                pos,
                "A yield expression is not allowed in formal parameters",
            );
        }
        if let Some(pos) = self.await_pos {
            return self.fail_at(
                pos,
                "An await expression is not allowed in formal parameters",
            );
        }
        Ok(())
    }

    // ----- primary expressions -----

    fn parse_primary(&mut self, fi: ForInit, refs: &mut Refs, for_new: bool) -> PResult<NodeId> {
        use TokenKind::*;
        if matches!(self.tok.kind, Slash | SlashEq) {
            let current = self.tok;
            self.tok = self.lx.rescan_regex(&current);
        }
        let tok = self.tok;
        let start = tok.start;
        match tok.kind {
            Ident => self.parse_identifier_expression(fi),
            This => {
                self.advance();
                self.mark_function_use(FunctionFlags::USES_THIS);
                Ok(self.node(NodeKind::This, start, tok.end))
            }
            Super => {
                self.advance();
                match self.tok.kind {
                    LParen if !for_new => {
                        if !self.allow_super_call() {
                            return self.fail(
                                Span::new(start, tok.end),
                                "'super()' is only valid in a derived class constructor",
                            );
                        }
                    }
                    Dot | LBracket => {
                        if !self.allow_super_property() {
                            return self.fail(
                                Span::new(start, tok.end),
                                "'super' is only valid inside a method",
                            );
                        }
                    }
                    _ => return self.unexpected(),
                }
                self.mark_function_use(FunctionFlags::USES_THIS);
                Ok(self.node(NodeKind::Super, start, tok.end))
            }
            Number => {
                if self.strict && tok.legacy_octal() {
                    return self.fail(
                        self.tok_span(),
                        "Octal literals are not allowed in strict mode",
                    );
                }
                self.advance();
                Ok(self.node(NodeKind::Number(tok.num), start, tok.end))
            }
            BigInt => {
                self.advance();
                Ok(self.node(NodeKind::BigInt(tok.atom), start, tok.end))
            }
            String => {
                if self.strict && tok.legacy_octal() {
                    return self.fail(
                        self.tok_span(),
                        "Octal escape sequences are not allowed in strict mode",
                    );
                }
                self.advance();
                Ok(self.node(NodeKind::String(tok.atom), start, tok.end))
            }
            Null => {
                self.advance();
                Ok(self.node(NodeKind::Null, start, tok.end))
            }
            True | False => {
                self.advance();
                Ok(self.node(NodeKind::Bool(tok.kind == True), start, tok.end))
            }
            Regex => {
                self.advance();
                let flags = tok.atom2.unwrap_or(atoms::EMPTY);
                Ok(self.node(
                    NodeKind::RegExp {
                        pattern: tok.atom,
                        flags,
                    },
                    start,
                    tok.end,
                ))
            }
            LParen => self.parse_paren(fi),
            LBracket => self.parse_array_literal(refs),
            LBrace => self.parse_object_literal(refs),
            Function => {
                self.advance();
                self.parse_function(start, FnKind::Expression, false)
            }
            Class => self.parse_class(false, true),
            New => self.parse_new(),
            NoSubstTemplate | TemplateHead => self.parse_template(false),
            Import => self.parse_import_expression(for_new),
            EscapedKeyword => {
                self.fail(self.tok_span(), "Keywords cannot contain escape sequences")
            }
            _ => self.unexpected(),
        }
    }

    /// An identifier in expression position: a reference, or the start of an
    /// arrow function or async function.
    fn parse_identifier_expression(&mut self, fi: ForInit) -> PResult<NodeId> {
        let tok = self.tok;
        let start = tok.start;
        let can_be_arrow = self.potential_arrow_at == Some(start);
        if tok.atom == atoms::ASYNC && !tok.escaped() {
            self.advance();
            if self.at(TokenKind::Function) && !self.tok.newline_before() {
                self.advance();
                return self.parse_function(start, FnKind::Expression, true);
            }
            if can_be_arrow && !self.tok.newline_before() {
                let is_for_await_of = self.potential_arrow_in_for_await
                    && self.tok.atom == atoms::OF
                    && !self.tok.escaped();
                if self.tok.kind == TokenKind::Ident && !is_for_await_of {
                    // `async x => ...`
                    let param = self.tok;
                    self.check_reserved(param.atom, self.tok_span())?;
                    self.advance();
                    if !self.at(TokenKind::Arrow) || self.tok.newline_before() {
                        return self.unexpected();
                    }
                    let mark = self.scratch.len();
                    let param_node = self.node(NodeKind::Ident(param.atom), param.start, param.end);
                    self.scratch.push(param_node);
                    return self.parse_arrow(start, mark, true, fi);
                }
            }
        } else {
            self.ident_token()?;
            self.advance();
        }
        let ident = self.node(NodeKind::Ident(tok.atom), start, tok.end);
        if can_be_arrow && self.at(TokenKind::Arrow) && !self.tok.newline_before() {
            let mark = self.scratch.len();
            self.scratch.push(ident);
            return self.parse_arrow(start, mark, false, fi);
        }
        Ok(ident)
    }

    /// `( ... )`: a parenthesised expression or arrow function parameters.
    fn parse_paren(&mut self, fi: ForInit) -> PResult<NodeId> {
        use TokenKind::*;
        let start = self.tok.start;
        let can_be_arrow = self.potential_arrow_at == Some(start);
        self.advance();
        if !can_be_arrow {
            let expr = self.parse_expression(ForInit::No)?;
            self.expect(RParen)?;
            return Ok(self.node(NodeKind::Paren { expr }, start, self.prev_end));
        }

        let old_yield = self.yield_pos.take();
        let old_await = self.await_pos.take();
        let mut refs = Refs::default();
        let mark = self.scratch.len();
        let inner_start = self.tok.start;
        let mut trailing_comma = false;
        let mut rest_start = None;
        while !self.at(RParen) {
            if self.scratch.len() > mark {
                self.expect(Comma)?;
                if self.at(RParen) {
                    trailing_comma = true;
                    break;
                }
            }
            if self.at(Ellipsis) {
                let rest_pos = self.tok.start;
                rest_start = Some(rest_pos);
                self.advance();
                let argument = self.parse_binding_target(BindMode::None)?;
                let rest = self.node(NodeKind::Rest { argument }, rest_pos, self.prev_end);
                self.scratch.push(rest);
                if self.at(Comma) {
                    return self.fail(
                        self.tok_span(),
                        "A rest parameter must be last in a parameter list",
                    );
                }
                break;
            }
            let item = self.parse_assign_cover(ForInit::No, &mut refs)?;
            self.scratch.push(item);
        }
        let inner_end = self.prev_end;
        self.expect(RParen)?;

        if self.at(Arrow) && !self.tok.newline_before() {
            self.check_await_yield_in_params()?;
            self.yield_pos = old_yield;
            self.await_pos = old_await;
            return self.parse_arrow(start, mark, false, fi);
        }

        let count = self.scratch.len() - mark;
        if count == 0 || trailing_comma {
            return self.fail_at(self.prev_end.saturating_sub(1), "Unexpected ')'");
        }
        if let Some(pos) = rest_start {
            return self.fail_at(pos, "Unexpected '...'");
        }
        self.check_refs(&refs)?;
        self.yield_pos = old_yield.or(self.yield_pos);
        self.await_pos = old_await.or(self.await_pos);
        let expr = if count == 1 {
            let only = self.scratch[mark];
            self.scratch.truncate(mark);
            only
        } else {
            let expressions = self.finish_list(mark);
            self.node(NodeKind::Sequence { expressions }, inner_start, inner_end)
        };
        Ok(self.node(NodeKind::Paren { expr }, start, self.prev_end))
    }

    fn parse_array_literal(&mut self, refs: &mut Refs) -> PResult<NodeId> {
        use TokenKind::*;
        let start = self.tok.start;
        self.advance();
        let mark = self.scratch.len();
        let mut spread_comma = false;
        while !self.at(RBracket) {
            if self.at(Comma) {
                let hole = self.node(NodeKind::Elision, self.tok.start, self.tok.start);
                self.scratch.push(hole);
                self.advance();
                continue;
            }
            if self.at(Ellipsis) {
                let spread_start = self.tok.start;
                self.advance();
                let argument = self.parse_assign_cover(ForInit::No, refs)?;
                let spread = self.node(NodeKind::Spread { argument }, spread_start, self.prev_end);
                self.scratch.push(spread);
                spread_comma |= self.at(Comma);
            } else {
                let element = self.parse_assign_cover(ForInit::No, refs)?;
                self.scratch.push(element);
            }
            if !self.at(RBracket) {
                self.expect(Comma)?;
            }
        }
        self.advance();
        let elements = self.finish_list(mark);
        Ok(self.node(
            NodeKind::Array {
                elements,
                spread_comma,
            },
            start,
            self.prev_end,
        ))
    }

    fn parse_object_literal(&mut self, refs: &mut Refs) -> PResult<NodeId> {
        use TokenKind::*;
        let start = self.tok.start;
        self.advance();
        let mark = self.scratch.len();
        let mut has_proto = false;
        let mut spread_comma = false;
        while !self.at(RBrace) {
            if self.at(Ellipsis) {
                let spread_start = self.tok.start;
                self.advance();
                let argument = self.parse_assign_cover(ForInit::No, refs)?;
                let spread = self.node(NodeKind::Spread { argument }, spread_start, self.prev_end);
                self.scratch.push(spread);
                spread_comma |= self.at(Comma);
            } else {
                let prop = self.parse_property(refs, &mut has_proto)?;
                self.scratch.push(prop);
            }
            if !self.at(RBrace) {
                self.expect(Comma)?;
            }
        }
        self.advance();
        let properties = self.finish_list(mark);
        Ok(self.node(
            NodeKind::Object {
                properties,
                spread_comma,
            },
            start,
            self.prev_end,
        ))
    }

    /// PropertyName. Returns the key node and whether it is computed.
    pub(crate) fn parse_property_key(&mut self, allow_private: bool) -> PResult<(NodeId, bool)> {
        use TokenKind::*;
        let tok = self.tok;
        match tok.kind {
            LBracket => {
                self.advance();
                let expr = self.parse_assign(ForInit::No)?;
                self.expect(RBracket)?;
                Ok((expr, true))
            }
            String => {
                if self.strict && tok.legacy_octal() {
                    return self.fail(
                        self.tok_span(),
                        "Octal escape sequences are not allowed in strict mode",
                    );
                }
                self.advance();
                Ok((
                    self.node(NodeKind::String(tok.atom), tok.start, tok.end),
                    false,
                ))
            }
            Number => {
                if self.strict && tok.legacy_octal() {
                    return self.fail(
                        self.tok_span(),
                        "Octal literals are not allowed in strict mode",
                    );
                }
                self.advance();
                Ok((
                    self.node(NodeKind::Number(tok.num), tok.start, tok.end),
                    false,
                ))
            }
            BigInt => {
                self.advance();
                Ok((
                    self.node(NodeKind::BigInt(tok.atom), tok.start, tok.end),
                    false,
                ))
            }
            PrivateName if allow_private => {
                self.advance();
                Ok((
                    self.node(NodeKind::PrivateName(tok.atom), tok.start, tok.end),
                    false,
                ))
            }
            kind if kind.is_identifier_name() => {
                self.advance();
                Ok((
                    self.node(NodeKind::Name(tok.atom), tok.start, tok.end),
                    false,
                ))
            }
            _ => self.unexpected(),
        }
    }

    fn parse_property(&mut self, refs: &mut Refs, has_proto: &mut bool) -> PResult<NodeId> {
        use TokenKind::*;
        let start = self.tok.start;
        let mut is_async = false;
        let mut is_generator = false;
        let mut kind = PropKind::Init;
        if self.is_contextual(atoms::ASYNC) {
            let next = self.peek();
            if !matches!(next.kind, Comma | RBrace | Colon | LParen | Eq) && !next.newline_before()
            {
                is_async = true;
                self.advance();
            }
        }
        if self.at(Star) {
            is_generator = true;
            self.advance();
        }
        if !is_async
            && !is_generator
            && (self.is_contextual(atoms::GET) || self.is_contextual(atoms::SET))
        {
            let next = self.peek();
            if is_property_key_start(next.kind) && next.kind != PrivateName {
                kind = if self.tok.atom == atoms::GET {
                    PropKind::Get
                } else {
                    PropKind::Set
                };
                self.advance();
            }
        }
        let key_tok = self.tok;
        let (key, computed) = self.parse_property_key(false)?;

        if is_async || is_generator || kind != PropKind::Init || self.at(LParen) {
            if !self.at(LParen) {
                return self.unexpected();
            }
            let extra_flags = match kind {
                PropKind::Get => FunctionFlags::GETTER,
                PropKind::Set => FunctionFlags::SETTER,
                PropKind::Init => FunctionFlags::default(),
            };
            let value = self.parse_method(is_async, is_generator, kind, 0, extra_flags)?;
            let flags = PropFlags {
                kind,
                computed,
                shorthand: false,
                method: kind == PropKind::Init,
            };
            return Ok(self.node(
                NodeKind::Property { key, value, flags },
                start,
                self.prev_end,
            ));
        }

        if self.eat(Colon) {
            let value = self.parse_assign_cover(ForInit::No, refs)?;
            let is_proto = !computed
                && matches!(self.kind(key), NodeKind::Name(name) | NodeKind::String(name) if name == atoms::PROTO);
            if is_proto {
                if *has_proto {
                    if refs.double_proto.is_none() {
                        refs.double_proto = Some(key_tok.start);
                    }
                } else {
                    *has_proto = true;
                }
            }
            let flags = PropFlags {
                kind,
                computed,
                shorthand: false,
                method: false,
            };
            return Ok(self.node(
                NodeKind::Property { key, value, flags },
                start,
                self.prev_end,
            ));
        }

        // Shorthand `{ a }` or cover initializer `{ a = 1 }`.
        let key_span = Span::new(key_tok.start, key_tok.end);
        match key_tok.kind {
            Ident => {}
            EscapedKeyword => {
                return self.fail(key_span, "Keywords cannot contain escape sequences");
            }
            kind if kind.is_keyword() => {
                return self.fail(
                    key_span,
                    "A reserved word cannot be used as a shorthand property",
                );
            }
            _ => return self.unexpected(),
        }
        self.check_reserved(key_tok.atom, key_span)?;
        let ident = self.node(NodeKind::Ident(key_tok.atom), key_tok.start, key_tok.end);
        let value = if self.at(Eq) {
            if refs.shorthand_assign.is_none() {
                refs.shorthand_assign = Some(self.tok.start);
            }
            self.advance();
            let default = self.parse_assign(ForInit::No)?;
            self.node(
                NodeKind::Assign {
                    op: AssignOp::Assign,
                    target: ident,
                    value: default,
                },
                key_tok.start,
                self.prev_end,
            )
        } else {
            ident
        };
        let flags = PropFlags {
            kind,
            computed: false,
            shorthand: true,
            method: false,
        };
        Ok(self.node(
            NodeKind::Property { key, value, flags },
            start,
            self.prev_end,
        ))
    }

    /// A template literal starting at the current token. Untagged templates
    /// must not contain invalid escapes.
    pub(crate) fn parse_template(&mut self, tagged: bool) -> PResult<NodeId> {
        use TokenKind::*;
        let start = self.tok.start;
        let mark = self.scratch.len();
        loop {
            let tok = self.tok;
            if !matches!(
                tok.kind,
                NoSubstTemplate | TemplateHead | TemplateMiddle | TemplateTail
            ) {
                return self.unexpected();
            }
            if !tagged && tok.atom2.is_none() {
                return self.fail(
                    self.tok_span(),
                    "Invalid escape sequence in template literal",
                );
            }
            let element = self.node(
                NodeKind::TemplateElement {
                    cooked: tok.atom2,
                    raw: tok.atom,
                },
                tok.start,
                tok.end,
            );
            self.scratch.push(element);
            self.advance();
            if matches!(tok.kind, NoSubstTemplate | TemplateTail) {
                break;
            }
            let expr = self.parse_expression(ForInit::No)?;
            self.scratch.push(expr);
            if !self.at(RBrace) {
                return self.fail(
                    self.tok_span(),
                    "Expected '}' to close the template substitution",
                );
            }
            let current = self.tok;
            self.tok = self.lx.rescan_template_continue(&current);
        }
        let parts = self.finish_list(mark);
        Ok(self.node(NodeKind::Template { parts }, start, self.prev_end))
    }

    fn parse_new(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        self.advance();
        if self.eat(TokenKind::Dot) {
            if !self.is_contextual(atoms::TARGET) {
                return self.fail(
                    self.tok_span(),
                    "The only valid meta property of 'new' is 'new.target'",
                );
            }
            self.advance();
            if !self.allow_new_target() {
                return self.fail(
                    Span::new(start, self.prev_end),
                    "'new.target' is only valid inside functions",
                );
            }
            self.mark_function_use(FunctionFlags::USES_THIS);
            return Ok(self.node(NodeKind::NewTarget, start, self.prev_end));
        }
        self.enter()?;
        let callee_start = self.tok.start;
        let mut refs = Refs::default();
        let atom = self.parse_primary(ForInit::No, &mut refs, true)?;
        self.check_refs(&refs)?;
        let callee = self.parse_subscript_chain(atom, callee_start, true, ForInit::No)?;
        let arguments = if self.at(TokenKind::LParen) {
            self.parse_arguments()?
        } else {
            NodeList::EMPTY
        };
        self.leave();
        Ok(self.node(NodeKind::New { callee, arguments }, start, self.prev_end))
    }

    /// `import(source)`, `import(source, options)` or `import.meta`.
    fn parse_import_expression(&mut self, for_new: bool) -> PResult<NodeId> {
        use TokenKind::*;
        let start = self.tok.start;
        self.advance();
        if self.at(LParen) && !for_new {
            self.advance();
            let source = self.parse_assign(ForInit::No)?;
            let mut options = None;
            if self.eat(Comma) && !self.at(RParen) {
                options = Some(self.parse_assign(ForInit::No)?);
                self.eat(Comma);
            }
            self.expect(RParen)?;
            return Ok(self.node(
                NodeKind::ImportCall { source, options },
                start,
                self.prev_end,
            ));
        }
        if self.eat(Dot) {
            if !self.is_contextual(atoms::META) {
                return self.fail(
                    self.tok_span(),
                    "The only valid meta property of 'import' is 'import.meta'",
                );
            }
            self.advance();
            if !self.is_module {
                return self.fail(
                    Span::new(start, self.prev_end),
                    "'import.meta' is only valid in modules",
                );
            }
            return Ok(self.node(NodeKind::ImportMeta, start, self.prev_end));
        }
        self.unexpected()
    }

    // ----- functions -----

    /// Starts a function-like context: a fresh scope, label set and
    /// yield/await bookkeeping. Strictness is inherited.
    pub(crate) fn enter_function(&mut self, scope_flags: u16) -> FnState {
        let saved = FnState {
            yield_pos: self.yield_pos.take(),
            await_pos: self.await_pos.take(),
            await_ident_pos: self.await_ident_pos.take(),
            dup_param: self.dup_param.take(),
            label_base: self.label_base,
            strict: self.strict,
        };
        self.label_base = self.labels.len();
        self.enter_scope(scope_flags);
        saved
    }

    /// Ends a function-like context, returning the `FunctionFlags` bits
    /// gathered in its scope plus `STRICT` if its code was strict.
    pub(crate) fn exit_function(&mut self, saved: FnState) -> FunctionFlags {
        let mut flags = FunctionFlags(self.exit_scope());
        if self.strict {
            flags.insert(FunctionFlags::STRICT);
        }
        self.labels.truncate(self.label_base);
        self.yield_pos = saved.yield_pos;
        self.await_pos = saved.await_pos;
        self.await_ident_pos = saved.await_ident_pos;
        self.dup_param = saved.dup_param;
        self.label_base = saved.label_base;
        self.strict = saved.strict;
        flags
    }

    /// A function declaration or expression; the current token is the one
    /// after `function`. `start` is the offset of `async` or `function`.
    pub(crate) fn parse_function(
        &mut self,
        start: u32,
        kind: FnKind,
        is_async: bool,
    ) -> PResult<NodeId> {
        let is_generator = self.at(TokenKind::Star);
        if is_generator {
            if kind == FnKind::Restricted {
                return self.fail(
                    self.tok_span(),
                    "Generators can only be declared at the top level or inside a block",
                );
            }
            self.advance();
        }
        let is_expression = kind == FnKind::Expression;
        let mut name = None;
        let anonymous_default = kind == FnKind::DefaultExport && self.at(TokenKind::LParen);
        if !is_expression && !anonymous_default {
            // A declaration's name belongs to the enclosing scope and is
            // subject to the enclosing context's reserved words.
            let (atom, span) = self.parse_binding_name()?;
            let bind = self.function_bind_kind(is_async, is_generator);
            self.declare(atom, bind, span)?;
            name = Some((atom, span));
        }
        let saved = self.enter_function(function_scope_flags(is_async, is_generator));
        if is_expression && !self.at(TokenKind::LParen) {
            // An expression's name is scoped to the function itself.
            name = Some(self.parse_binding_name()?);
        }
        self.parse_function_rest(start, saved, name, is_async, is_generator, is_expression)
    }

    /// The parameters and body of a function whose context `saved` was
    /// entered by the caller; the current token is `(`.
    fn parse_function_rest(
        &mut self,
        start: u32,
        saved: FnState,
        name: Option<(Atom, Span)>,
        is_async: bool,
        is_generator: bool,
        is_expression: bool,
    ) -> PResult<NodeId> {
        let (params, simple) = self.parse_params()?;
        let body = self.parse_function_body(params, simple, name, false, false)?;
        let mut flags = self.exit_function(saved);
        if is_async {
            flags.insert(FunctionFlags::ASYNC);
        }
        if is_generator {
            flags.insert(FunctionFlags::GENERATOR);
        }
        if simple {
            flags.insert(FunctionFlags::SIMPLE_PARAMS);
        }
        let id = self.add_function(FunctionData {
            name: name.map(|(atom, _)| atom),
            params,
            body,
            flags,
        });
        let node_kind = if is_expression {
            NodeKind::Function(id)
        } else {
            NodeKind::FunctionDecl(id)
        };
        Ok(self.node(node_kind, start, self.prev_end))
    }

    /// A method, accessor or constructor body, starting at `(`. Returns a
    /// `Function` node.
    pub(crate) fn parse_method(
        &mut self,
        is_async: bool,
        is_generator: bool,
        kind: PropKind,
        extra_scope_flags: u16,
        extra_flags: FunctionFlags,
    ) -> PResult<NodeId> {
        let start = self.tok.start;
        let saved = self.enter_function(
            function_scope_flags(is_async, is_generator) | SC_SUPER | extra_scope_flags,
        );
        let (params, simple) = self.parse_params()?;
        let count = self.list_len(params);
        match kind {
            PropKind::Get if count != 0 => {
                return self.fail(
                    Span::new(start, self.prev_end),
                    "A getter must not have parameters",
                );
            }
            PropKind::Set => {
                let ok = count == 1
                    && !matches!(self.kind(self.list_get(params, 0)), NodeKind::Rest { .. });
                if !ok {
                    return self.fail(
                        Span::new(start, self.prev_end),
                        "A setter must have exactly one parameter",
                    );
                }
            }
            _ => {}
        }
        let body = self.parse_function_body(params, simple, None, false, true)?;
        let mut flags = self.exit_function(saved) | FunctionFlags::METHOD | extra_flags;
        if is_async {
            flags.insert(FunctionFlags::ASYNC);
        }
        if is_generator {
            flags.insert(FunctionFlags::GENERATOR);
        }
        if simple {
            flags.insert(FunctionFlags::SIMPLE_PARAMS);
        }
        let id = self.add_function(FunctionData {
            name: None,
            params,
            body,
            flags,
        });
        Ok(self.node(NodeKind::Function(id), start, self.prev_end))
    }

    /// `( FormalParameters )`. Returns the parameter list and whether it is
    /// a simple parameter list.
    fn parse_params(&mut self) -> PResult<(NodeList, bool)> {
        self.expect(TokenKind::LParen)?;
        self.parse_param_list(TokenKind::RParen)
    }

    /// FormalParameters and the token that ends them: `)`, or the end of
    /// the input when the parameters are a text of their own.
    fn parse_param_list(&mut self, end: TokenKind) -> PResult<(NodeList, bool)> {
        use TokenKind::*;
        let mark = self.scratch.len();
        let mut simple = true;
        while !self.at(end) {
            if self.at(Ellipsis) {
                let rest_start = self.tok.start;
                self.advance();
                let argument = self.parse_binding_target(BindMode::Param)?;
                let rest = self.node(NodeKind::Rest { argument }, rest_start, self.prev_end);
                self.scratch.push(rest);
                simple = false;
                if self.at(Comma) {
                    return self.fail(
                        self.tok_span(),
                        "A rest parameter must be last in a parameter list",
                    );
                }
                break;
            }
            let param = self.parse_binding_element(BindMode::Param)?;
            if !matches!(self.kind(param), NodeKind::BindingIdent(_)) {
                simple = false;
            }
            self.scratch.push(param);
            if !self.at(end) {
                self.expect(Comma)?;
            }
        }
        self.expect(end)?;
        self.check_await_yield_in_params()?;
        Ok((self.finish_list(mark), simple))
    }

    // ----- the Function constructor (20.2.1.1.1 CreateDynamicFunction) -----

    /// The parameter text alone: FormalParameters[?Yield, ?Await] and
    /// nothing after them. Checks only; the caller parses the function as a
    /// whole afterwards, which is where the rules that need the body apply
    /// (duplicates, `"use strict"`).
    pub(crate) fn parse_dynamic_params(&mut self, kind: DynamicFunctionKind) -> PResult<()> {
        let saved = self.enter_function(function_scope_flags(kind.is_async(), kind.is_generator()));
        self.parse_param_list(TokenKind::Eof)?;
        self.exit_function(saved);
        Ok(())
    }

    /// The body text alone: FunctionBody[?Yield, ?Await] and nothing after
    /// it. Checks only.
    pub(crate) fn parse_dynamic_body(&mut self, kind: DynamicFunctionKind) -> PResult<()> {
        let saved = self.enter_function(function_scope_flags(kind.is_async(), kind.is_generator()));
        let mark = self.scratch.len();
        self.parse_directives(Some(true))?;
        while !self.at(TokenKind::Eof) {
            let stmt = self.parse_statement(StmtCtx::List)?;
            self.scratch.push(stmt);
        }
        self.scratch.truncate(mark);
        self.exit_function(saved);
        Ok(())
    }

    /// The whole source text of a dynamic function,
    /// `function anonymous(parameters\n) {\nbody\n}` with the prefix of its
    /// kind, as the expression statement it is. The name is part of the
    /// text only: the function gets no name and so no binding of itself,
    /// as CreateDynamicFunction creates it without evaluating the
    /// expression.
    pub(crate) fn parse_dynamic_function(&mut self, kind: DynamicFunctionKind) -> PResult<NodeId> {
        let start = self.tok.start;
        let is_async = kind.is_async();
        let is_generator = kind.is_generator();
        if is_async {
            self.expect_contextual(atoms::ASYNC)?;
        }
        self.expect(TokenKind::Function)?;
        if is_generator {
            self.expect(TokenKind::Star)?;
        }
        if !self.at(TokenKind::Ident) {
            return self.unexpected();
        }
        self.advance();
        let saved = self.enter_function(function_scope_flags(is_async, is_generator));
        let function =
            self.parse_function_rest(start, saved, None, is_async, is_generator, true)?;
        if !self.at(TokenKind::Eof) {
            return self.unexpected();
        }
        Ok(self.node(
            NodeKind::ExprStmt {
                expr: function,
                directive: false,
            },
            start,
            self.prev_end,
        ))
    }

    /// `{ FunctionBody }`, including the directive prologue and the checks
    /// that depend on whether the body is strict.
    fn parse_function_body(
        &mut self,
        params: NodeList,
        simple_params: bool,
        name: Option<(Atom, Span)>,
        is_arrow: bool,
        is_method: bool,
    ) -> PResult<NodeId> {
        let start = self.tok.start;
        self.expect(TokenKind::LBrace)?;
        let was_strict = self.strict;
        let mark = self.scratch.len();
        self.parse_directives(Some(simple_params))?;
        if self.strict && !was_strict {
            // The directive applies retroactively to the name and parameters.
            if let Some((atom, span)) = name {
                self.check_strict_binding_name(atom, span)?;
            }
            for i in 0..self.list_len(params) {
                let param = self.list_get(params, i);
                if let NodeKind::BindingIdent(atom) = self.kind(param) {
                    self.check_strict_binding_name(atom, self.span(param))?;
                }
            }
        }
        if let Some(span) = self.dup_param
            && (self.strict || !simple_params || is_arrow || is_method)
        {
            return self.fail(span, "Duplicate parameter name");
        }
        while !self.at(TokenKind::RBrace) {
            if self.at(TokenKind::Eof) {
                return self.unexpected();
            }
            let stmt = self.parse_statement(StmtCtx::List)?;
            self.scratch.push(stmt);
        }
        self.advance();
        let body = self.finish_list(mark);
        Ok(self.node(NodeKind::FunctionBody { body }, start, self.prev_end))
    }

    /// An arrow function whose parameters, parsed as expressions, sit on the
    /// scratch stack above `mark`. The current token is `=>`.
    fn parse_arrow(
        &mut self,
        start: u32,
        mark: usize,
        is_async: bool,
        fi: ForInit,
    ) -> PResult<NodeId> {
        let saved = self.enter_function(function_scope_flags(is_async, false) | SC_ARROW);
        let count = self.scratch.len() - mark;
        let mut simple = true;
        for i in 0..count {
            let param = self.scratch[mark + i];
            match self.kind(param) {
                NodeKind::Spread { argument } => {
                    if i + 1 != count {
                        return self.fail(
                            self.span(param),
                            "A rest parameter must be last in a parameter list",
                        );
                    }
                    self.convert_to_binding(argument, false)?;
                    self.set_kind(param, NodeKind::Rest { argument });
                    simple = false;
                }
                NodeKind::Rest { .. } => simple = false,
                _ => {
                    self.convert_to_binding(param, true)?;
                    if !matches!(self.kind(param), NodeKind::BindingIdent(_)) {
                        simple = false;
                    }
                }
            }
            self.declare_pattern(param, BindMode::Param)?;
        }
        if let Some(span) = self.dup_param {
            return self.fail(span, "Duplicate parameter name");
        }
        let params = self.finish_list(mark);
        self.advance();

        let mut flags = FunctionFlags::ARROW;
        let body;
        if self.at(TokenKind::LBrace) {
            body = self.parse_function_body(params, simple, None, true, false)?;
        } else {
            body = self.parse_assign(fi)?;
            flags.insert(FunctionFlags::EXPRESSION_BODY);
        }
        flags = flags | self.exit_function(saved);
        if is_async {
            flags.insert(FunctionFlags::ASYNC);
        }
        if simple {
            flags.insert(FunctionFlags::SIMPLE_PARAMS);
        }
        let id = self.add_function(FunctionData {
            name: None,
            params,
            body,
            flags,
        });
        Ok(self.node(NodeKind::Arrow(id), start, self.prev_end))
    }

    /// The directive prologue of a program or function body. Directive
    /// statements are pushed on the scratch stack; `"use strict"` turns on
    /// strict mode. `simple_params` is `Some` for function bodies.
    pub(crate) fn parse_directives(&mut self, simple_params: Option<bool>) -> PResult<()> {
        let mut octal: Option<Span> = None;
        while self.at(TokenKind::String) {
            let tok = self.tok;
            let span = self.tok_span();
            let stmt = self.parse_statement(StmtCtx::List)?;
            self.scratch.push(stmt);
            let NodeKind::ExprStmt { expr, .. } = self.kind(stmt) else {
                break;
            };
            if !matches!(self.kind(expr), NodeKind::String(_)) || self.span(expr) != span {
                break;
            }
            self.set_kind(
                stmt,
                NodeKind::ExprStmt {
                    expr,
                    directive: true,
                },
            );
            if tok.legacy_octal() && octal.is_none() {
                octal = Some(span);
            }
            let raw = self
                .src
                .get(tok.start as usize + 1..(tok.end as usize).saturating_sub(1));
            if raw == Some("use strict") {
                if simple_params == Some(false) {
                    return self.fail(
                        span,
                        "'use strict' is not allowed in a function with a non-simple parameter list",
                    );
                }
                self.strict = true;
            }
        }
        if self.strict
            && let Some(span) = octal
        {
            return self.fail(
                span,
                "Octal escape sequences are not allowed in strict mode",
            );
        }
        Ok(())
    }
}
