//! Binding patterns, and the reinterpretation of parsed expressions as
//! assignment or binding patterns (the cover grammars).

use super::scope::Bind;
use super::{ForInit, PResult, Parser};
use crate::ast::{AssignOp, NodeId, NodeKind, PropFlags, PropKind, Span};
use crate::atom::{Atom, atoms};
use crate::token::TokenKind;

/// What to do with the names a binding pattern introduces.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum BindMode {
    /// Leave them undeclared.
    None,
    Var,
    /// `let`, `const`: lexical, and the name `let` itself is forbidden.
    Lexical,
    /// Formal parameter.
    Param,
    /// Destructuring catch parameter.
    Catch,
    /// Plain-identifier catch parameter.
    SimpleCatch,
}

impl Parser<'_> {
    pub(crate) fn declare_binding(
        &mut self,
        name: Atom,
        span: Span,
        mode: BindMode,
    ) -> PResult<()> {
        match mode {
            BindMode::None => Ok(()),
            BindMode::Var => self.declare(name, Bind::Var, span),
            BindMode::Param => self.declare_param(name, span),
            BindMode::Lexical => {
                if name == atoms::LET {
                    return self.fail(span, "'let' is not allowed as a lexically bound name");
                }
                self.declare(name, Bind::Lexical, span)
            }
            BindMode::Catch => self.declare(name, Bind::Lexical, span),
            BindMode::SimpleCatch => self.declare(name, Bind::SimpleCatch, span),
        }
    }

    /// BindingIdentifier or BindingPattern.
    pub(crate) fn parse_binding_target(&mut self, mode: BindMode) -> PResult<NodeId> {
        self.enter()?;
        let result = match self.tok.kind {
            TokenKind::LBracket => self.parse_array_binding(mode),
            TokenKind::LBrace => self.parse_object_binding(mode),
            _ => self.parse_binding_ident(mode),
        };
        self.leave();
        result
    }

    pub(crate) fn parse_binding_ident(&mut self, mode: BindMode) -> PResult<NodeId> {
        let (name, span) = self.parse_binding_name()?;
        self.declare_binding(name, span, mode)?;
        Ok(self.node(NodeKind::BindingIdent(name), span.start, span.end))
    }

    /// BindingElement: a target with an optional default value.
    pub(crate) fn parse_binding_element(&mut self, mode: BindMode) -> PResult<NodeId> {
        let start = self.tok.start;
        let target = self.parse_binding_target(mode)?;
        if self.eat(TokenKind::Eq) {
            let default = self.parse_assign(ForInit::No)?;
            return Ok(self.node(
                NodeKind::WithDefault { target, default },
                start,
                self.prev_end,
            ));
        }
        Ok(target)
    }

    fn parse_array_binding(&mut self, mode: BindMode) -> PResult<NodeId> {
        let start = self.tok.start;
        self.advance();
        let mark = self.scratch.len();
        loop {
            match self.tok.kind {
                TokenKind::RBracket => break,
                TokenKind::Comma => {
                    let hole = self.node(NodeKind::Elision, self.tok.start, self.tok.start);
                    self.scratch.push(hole);
                    self.advance();
                    continue;
                }
                TokenKind::Ellipsis => {
                    let rest_start = self.tok.start;
                    self.advance();
                    let argument = self.parse_binding_target(mode)?;
                    let rest = self.node(NodeKind::Rest { argument }, rest_start, self.prev_end);
                    self.scratch.push(rest);
                    if self.at(TokenKind::Comma) {
                        return self.fail(
                            self.tok_span(),
                            "A rest element must be last in a destructuring pattern",
                        );
                    }
                    if !self.at(TokenKind::RBracket) {
                        return self.unexpected();
                    }
                    break;
                }
                _ => {
                    let element = self.parse_binding_element(mode)?;
                    self.scratch.push(element);
                }
            }
            if !self.at(TokenKind::RBracket) {
                self.expect(TokenKind::Comma)?;
            }
        }
        self.advance();
        let elements = self.finish_list(mark);
        Ok(self.node(NodeKind::ArrayPattern { elements }, start, self.prev_end))
    }

    fn parse_object_binding(&mut self, mode: BindMode) -> PResult<NodeId> {
        let start = self.tok.start;
        self.advance();
        let mark = self.scratch.len();
        while !self.at(TokenKind::RBrace) {
            if self.at(TokenKind::Ellipsis) {
                let rest_start = self.tok.start;
                self.advance();
                let argument = self.parse_binding_ident(mode)?;
                let rest = self.node(NodeKind::Rest { argument }, rest_start, self.prev_end);
                self.scratch.push(rest);
                if self.at(TokenKind::Comma) {
                    return self.fail(
                        self.tok_span(),
                        "A rest element must be last in a destructuring pattern",
                    );
                }
                if !self.at(TokenKind::RBrace) {
                    return self.unexpected();
                }
                break;
            }
            let prop_start = self.tok.start;
            let key_tok = self.tok;
            let (key, computed) = self.parse_property_key(false)?;
            let mut shorthand = false;
            let value = if self.eat(TokenKind::Colon) {
                self.parse_binding_element(mode)?
            } else {
                // Shorthand: the key is also the bound name.
                shorthand = true;
                let key_span = Span::new(key_tok.start, key_tok.end);
                match key_tok.kind {
                    TokenKind::Ident => {}
                    TokenKind::EscapedKeyword => {
                        return self.fail(key_span, "Keywords cannot contain escape sequences");
                    }
                    _ => return self.unexpected(),
                }
                self.check_binding_name(key_tok.atom, key_span)?;
                self.declare_binding(key_tok.atom, key_span, mode)?;
                let target = self.node(
                    NodeKind::BindingIdent(key_tok.atom),
                    key_tok.start,
                    key_tok.end,
                );
                if self.eat(TokenKind::Eq) {
                    let default = self.parse_assign(ForInit::No)?;
                    self.node(
                        NodeKind::WithDefault { target, default },
                        key_tok.start,
                        self.prev_end,
                    )
                } else {
                    target
                }
            };
            let flags = PropFlags {
                kind: PropKind::Init,
                computed,
                shorthand,
                method: false,
            };
            let prop = self.node(
                NodeKind::Property { key, value, flags },
                prop_start,
                self.prev_end,
            );
            self.scratch.push(prop);
            if !self.at(TokenKind::RBrace) {
                self.expect(TokenKind::Comma)?;
            }
        }
        self.advance();
        let properties = self.finish_list(mark);
        Ok(self.node(NodeKind::ObjectPattern { properties }, start, self.prev_end))
    }

    // ----- expressions reinterpreted as patterns -----

    fn is_simple_target_kind(kind: NodeKind) -> bool {
        matches!(
            kind,
            NodeKind::Ident(_)
                | NodeKind::Member { .. }
                | NodeKind::Index { .. }
                | NodeKind::PrivateMember { .. }
        )
    }

    /// Annex B.3.9 (Runtime Errors for Function Call Assignment Targets): in
    /// sloppy code a call such as `f() = 1` is not an early error; evaluating
    /// it throws a ReferenceError. Applies to `=`, the arithmetic compound
    /// assignments, `++`/`--` and `for-in`/`for-of` heads, but not to the
    /// logical assignments or to destructuring targets.
    pub(crate) fn is_web_compat_target(&self, id: NodeId) -> bool {
        if self.strict {
            return false;
        }
        match self.kind(self.strip_parens(id)) {
            NodeKind::Call {
                callee,
                optional: false,
                ..
            } => !matches!(self.kind(callee), NodeKind::Super),
            _ => false,
        }
    }

    /// Requires `id` to be a simple assignment target: an identifier or a
    /// property access, possibly parenthesised. Used for compound
    /// assignment, `++`/`--`, and the leaves of assignment patterns.
    pub(crate) fn check_simple_target(&mut self, id: NodeId) -> PResult<()> {
        let inner = self.strip_parens(id);
        match self.kind(inner) {
            NodeKind::Ident(name) => {
                if self.strict && (name == atoms::EVAL || name == atoms::ARGUMENTS) {
                    let message =
                        format!("Cannot assign to '{}' in strict mode", self.atom_text(name));
                    return self.fail(self.span(inner), message);
                }
                Ok(())
            }
            NodeKind::Member { .. } | NodeKind::Index { .. } | NodeKind::PrivateMember { .. } => {
                Ok(())
            }
            NodeKind::OptionalChain { .. } => self.fail(
                self.span(id),
                "An optional chain cannot be an assignment target",
            ),
            _ => self.fail(self.span(id), "Invalid assignment target"),
        }
    }

    /// Reinterprets the expression `id` as the left side of `=`: an object or
    /// array literal becomes an assignment pattern, anything else must be a
    /// simple target. With `element`, `target = default` is also accepted.
    pub(crate) fn convert_to_assign_target(&mut self, id: NodeId, element: bool) -> PResult<()> {
        match self.kind(id) {
            NodeKind::Ident(_)
            | NodeKind::Member { .. }
            | NodeKind::Index { .. }
            | NodeKind::PrivateMember { .. } => self.check_simple_target(id),
            NodeKind::Paren { .. } => {
                let inner = self.strip_parens(id);
                if Self::is_simple_target_kind(self.kind(inner)) {
                    self.check_simple_target(inner)
                } else {
                    self.fail(self.span(id), "Invalid parenthesized assignment target")
                }
            }
            NodeKind::Object {
                properties,
                spread_comma,
            } => {
                if spread_comma {
                    return self.fail(
                        self.span(id),
                        "A rest element must be last in a destructuring pattern",
                    );
                }
                let count = self.list_len(properties);
                for i in 0..count {
                    let prop = self.list_get(properties, i);
                    match self.kind(prop) {
                        NodeKind::Property { key, value, flags } => {
                            if flags.kind != PropKind::Init || flags.method {
                                return self.fail(
                                    self.span(key),
                                    "An object pattern cannot contain methods or accessors",
                                );
                            }
                            self.convert_to_assign_target(value, true)?;
                        }
                        NodeKind::Spread { argument } => {
                            if i + 1 != count {
                                return self.fail(
                                    self.span(prop),
                                    "A rest element must be last in a destructuring pattern",
                                );
                            }
                            let inner = self.strip_parens(argument);
                            if !Self::is_simple_target_kind(self.kind(inner)) {
                                return self
                                    .fail(self.span(argument), "Invalid rest element target");
                            }
                            self.check_simple_target(inner)?;
                            self.set_kind(prop, NodeKind::Rest { argument });
                        }
                        _ => {
                            return self
                                .fail(self.span(prop), "Invalid destructuring assignment target");
                        }
                    }
                }
                self.set_kind(id, NodeKind::ObjectPattern { properties });
                Ok(())
            }
            NodeKind::Array {
                elements,
                spread_comma,
            } => {
                if spread_comma {
                    return self.fail(
                        self.span(id),
                        "A rest element must be last in a destructuring pattern",
                    );
                }
                let count = self.list_len(elements);
                for i in 0..count {
                    let element_id = self.list_get(elements, i);
                    match self.kind(element_id) {
                        NodeKind::Elision => {}
                        NodeKind::Spread { argument } => {
                            if i + 1 != count {
                                return self.fail(
                                    self.span(element_id),
                                    "A rest element must be last in a destructuring pattern",
                                );
                            }
                            self.convert_to_assign_target(argument, false)?;
                            self.set_kind(element_id, NodeKind::Rest { argument });
                        }
                        _ => self.convert_to_assign_target(element_id, true)?,
                    }
                }
                self.set_kind(id, NodeKind::ArrayPattern { elements });
                Ok(())
            }
            NodeKind::Assign {
                op: AssignOp::Assign,
                target,
                value,
            } if element => {
                // The target was converted when the inner `=` was parsed,
                // except for shorthand `{ a = 1 }`; checking again is harmless.
                self.convert_to_assign_target(target, false)?;
                self.set_kind(
                    id,
                    NodeKind::WithDefault {
                        target,
                        default: value,
                    },
                );
                Ok(())
            }
            NodeKind::ObjectPattern { .. } | NodeKind::ArrayPattern { .. } => Ok(()),
            NodeKind::WithDefault { .. } if element => Ok(()),
            _ => self.fail(self.span(id), "Invalid destructuring assignment target"),
        }
    }

    /// Reinterprets the expression `id` as a binding pattern (an arrow
    /// function parameter). Identifiers become `BindingIdent`s; property
    /// accesses and parentheses are rejected.
    pub(crate) fn convert_to_binding(&mut self, id: NodeId, element: bool) -> PResult<()> {
        match self.kind(id) {
            NodeKind::Ident(name) => {
                self.check_binding_name(name, self.span(id))?;
                self.set_kind(id, NodeKind::BindingIdent(name));
                Ok(())
            }
            NodeKind::BindingIdent(_) => Ok(()),
            NodeKind::Object {
                properties,
                spread_comma,
            } => {
                if spread_comma {
                    return self.fail(
                        self.span(id),
                        "A rest element must be last in a destructuring pattern",
                    );
                }
                self.convert_binding_properties(properties)?;
                self.set_kind(id, NodeKind::ObjectPattern { properties });
                Ok(())
            }
            NodeKind::ObjectPattern { properties } => self.convert_binding_properties(properties),
            NodeKind::Array {
                elements,
                spread_comma,
            } => {
                if spread_comma {
                    return self.fail(
                        self.span(id),
                        "A rest element must be last in a destructuring pattern",
                    );
                }
                self.convert_binding_elements(elements)?;
                self.set_kind(id, NodeKind::ArrayPattern { elements });
                Ok(())
            }
            NodeKind::ArrayPattern { elements } => self.convert_binding_elements(elements),
            NodeKind::Assign {
                op: AssignOp::Assign,
                target,
                value,
            } if element => {
                self.convert_to_binding(target, false)?;
                self.set_kind(
                    id,
                    NodeKind::WithDefault {
                        target,
                        default: value,
                    },
                );
                Ok(())
            }
            NodeKind::WithDefault { target, .. } if element => {
                self.convert_to_binding(target, false)
            }
            _ => self.fail(self.span(id), "Invalid destructuring target"),
        }
    }

    fn convert_binding_properties(&mut self, properties: crate::ast::NodeList) -> PResult<()> {
        let count = self.list_len(properties);
        for i in 0..count {
            let prop = self.list_get(properties, i);
            match self.kind(prop) {
                NodeKind::Property { key, value, flags } => {
                    if flags.kind != PropKind::Init || flags.method {
                        return self.fail(
                            self.span(key),
                            "An object pattern cannot contain methods or accessors",
                        );
                    }
                    self.convert_to_binding(value, true)?;
                }
                NodeKind::Spread { argument } | NodeKind::Rest { argument } => {
                    if i + 1 != count {
                        return self.fail(
                            self.span(prop),
                            "A rest element must be last in a destructuring pattern",
                        );
                    }
                    if !matches!(
                        self.kind(argument),
                        NodeKind::Ident(_) | NodeKind::BindingIdent(_)
                    ) {
                        return self.fail(
                            self.span(argument),
                            "A rest property must bind an identifier",
                        );
                    }
                    self.convert_to_binding(argument, false)?;
                    self.set_kind(prop, NodeKind::Rest { argument });
                }
                _ => return self.fail(self.span(prop), "Invalid destructuring target"),
            }
        }
        Ok(())
    }

    fn convert_binding_elements(&mut self, elements: crate::ast::NodeList) -> PResult<()> {
        let count = self.list_len(elements);
        for i in 0..count {
            let element_id = self.list_get(elements, i);
            match self.kind(element_id) {
                NodeKind::Elision => {}
                NodeKind::Spread { argument } | NodeKind::Rest { argument } => {
                    if i + 1 != count {
                        return self.fail(
                            self.span(element_id),
                            "A rest element must be last in a destructuring pattern",
                        );
                    }
                    self.convert_to_binding(argument, false)?;
                    self.set_kind(element_id, NodeKind::Rest { argument });
                }
                _ => self.convert_to_binding(element_id, true)?,
            }
        }
        Ok(())
    }

    /// Declares every name bound by the pattern `id`.
    pub(crate) fn declare_pattern(&mut self, id: NodeId, mode: BindMode) -> PResult<()> {
        match self.kind(id) {
            NodeKind::BindingIdent(name) => self.declare_binding(name, self.span(id), mode),
            NodeKind::ArrayPattern { elements } => {
                for i in 0..self.list_len(elements) {
                    let element = self.list_get(elements, i);
                    self.declare_pattern(element, mode)?;
                }
                Ok(())
            }
            NodeKind::ObjectPattern { properties } => {
                for i in 0..self.list_len(properties) {
                    let prop = self.list_get(properties, i);
                    self.declare_pattern(prop, mode)?;
                }
                Ok(())
            }
            NodeKind::Property { value, .. } => self.declare_pattern(value, mode),
            NodeKind::WithDefault { target, .. } => self.declare_pattern(target, mode),
            NodeKind::Rest { argument } => self.declare_pattern(argument, mode),
            _ => Ok(()),
        }
    }

    /// Appends the names bound by the pattern `id` to `out`.
    pub(crate) fn collect_bound_names(&self, id: NodeId, out: &mut Vec<(Atom, Span)>) {
        match self.kind(id) {
            NodeKind::BindingIdent(name) => out.push((name, self.span(id))),
            NodeKind::ArrayPattern { elements } => {
                for i in 0..self.list_len(elements) {
                    self.collect_bound_names(self.list_get(elements, i), out);
                }
            }
            NodeKind::ObjectPattern { properties } => {
                for i in 0..self.list_len(properties) {
                    self.collect_bound_names(self.list_get(properties, i), out);
                }
            }
            NodeKind::Property { value, .. } => self.collect_bound_names(value, out),
            NodeKind::WithDefault { target, .. } => self.collect_bound_names(target, out),
            NodeKind::Rest { argument } => self.collect_bound_names(argument, out),
            _ => {}
        }
    }

    /// After a function body turned out to be strict: re-validates a simple
    /// parameter list and the function's own name under strict rules.
    pub(crate) fn check_strict_binding_name(&mut self, name: Atom, span: Span) -> PResult<()> {
        if name.is_strict_reserved() || name == atoms::EVAL || name == atoms::ARGUMENTS {
            let message = format!("'{}' cannot be bound in strict mode", self.atom_text(name));
            return self.fail(span, message);
        }
        Ok(())
    }
}
