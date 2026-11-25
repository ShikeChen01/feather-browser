//! Class declarations and expressions (ECMA-262 15.7).

use super::expr::is_property_key_start;
use super::scope::{Bind, SC_DIRECT_SUPER, SC_FIELD_INIT, SC_STATIC_BLOCK, SC_SUPER};
use super::stmt::StmtCtx;
use super::{ForInit, PResult, Parser, Refs};
use crate::ast::{FunctionFlags, MethodKind, NodeId, NodeKind, PropKind};
use crate::atom::atoms;
use crate::token::TokenKind;

impl Parser<'_> {
    /// A class declaration or expression; the current token is `class`.
    /// All of a class is strict code.
    pub(crate) fn parse_class(
        &mut self,
        is_declaration: bool,
        name_optional: bool,
    ) -> PResult<NodeId> {
        use TokenKind::*;
        let start = self.tok.start;
        self.advance();
        let outer_strict = self.strict;
        self.strict = true;

        let mut name = None;
        if matches!(self.tok.kind, Ident | EscapedKeyword) {
            let (atom, span) = self.parse_binding_name()?;
            if is_declaration {
                self.declare(atom, Bind::Lexical, span)?;
            }
            name = Some(self.node(NodeKind::BindingIdent(atom), span.start, span.end));
        } else if is_declaration && !name_optional {
            return self.fail(self.tok_span(), "A class declaration must have a name");
        }

        let mut superclass = None;
        if self.eat(Extends) {
            let mut refs = Refs::default();
            let heritage = self.parse_subscripts(ForInit::No, &mut refs)?;
            self.check_refs(&refs)?;
            superclass = Some(heritage);
        }

        self.enter_class_body();
        let body_start = self.tok.start;
        self.expect(LBrace)?;
        let mark = self.scratch.len();
        let mut has_constructor = false;
        while !self.at(RBrace) {
            if self.eat(Semi) {
                continue;
            }
            if self.at(Eof) {
                return self.unexpected();
            }
            let member = self.parse_class_member(superclass.is_some(), &mut has_constructor)?;
            self.scratch.push(member);
        }
        self.advance();
        let members = self.finish_list(mark);
        let body = self.node(NodeKind::ClassBody { members }, body_start, self.prev_end);
        self.strict = outer_strict;
        self.exit_class_body()?;
        let kind = if is_declaration {
            NodeKind::ClassDecl {
                name,
                superclass,
                body,
            }
        } else {
            NodeKind::Class {
                name,
                superclass,
                body,
            }
        };
        Ok(self.node(kind, start, self.prev_end))
    }

    fn parse_class_member(
        &mut self,
        has_superclass: bool,
        has_constructor: &mut bool,
    ) -> PResult<NodeId> {
        use TokenKind::*;
        let start = self.tok.start;
        let mut is_static = false;
        let mut is_async = false;
        let mut is_generator = false;
        let mut accessor = PropKind::Init;
        // A modifier word that turns out to be the member's own name.
        let mut key = None;

        if self.is_contextual(atoms::STATIC) {
            let next = self.peek();
            if next.kind == LBrace {
                self.advance();
                return self.parse_static_block(start);
            }
            if is_property_key_start(next.kind) || next.kind == Star {
                is_static = true;
                self.advance();
            } else {
                key = Some(self.parse_property_key(true)?);
            }
        }
        if key.is_none() && self.is_contextual(atoms::ASYNC) {
            let next = self.peek();
            if (is_property_key_start(next.kind) || next.kind == Star) && !next.newline_before() {
                is_async = true;
                self.advance();
            } else {
                key = Some(self.parse_property_key(true)?);
            }
        }
        if key.is_none() && self.eat(Star) {
            is_generator = true;
        }
        if key.is_none()
            && !is_async
            && !is_generator
            && (self.is_contextual(atoms::GET) || self.is_contextual(atoms::SET))
        {
            let next = self.peek();
            if is_property_key_start(next.kind) {
                accessor = if self.tok.atom == atoms::GET {
                    PropKind::Get
                } else {
                    PropKind::Set
                };
                self.advance();
            } else {
                key = Some(self.parse_property_key(true)?);
            }
        }
        let (key, computed) = match key {
            Some(key) => key,
            None => self.parse_property_key(true)?,
        };
        let key_span = self.span(key);
        let key_kind = self.kind(key);
        // The member's name, when it is known statically.
        let plain_name = match key_kind {
            NodeKind::Name(atom) | NodeKind::String(atom) if !computed => Some(atom),
            _ => None,
        };
        let private_name = match key_kind {
            NodeKind::PrivateName(atom) if !computed => Some(atom),
            _ => None,
        };
        if private_name == Some(atoms::CONSTRUCTOR) {
            return self.fail(
                key_span,
                "Classes cannot have an element named '#constructor'",
            );
        }

        if self.at(LParen) || accessor != PropKind::Init || is_generator || is_async {
            if !self.at(LParen) {
                return self.unexpected();
            }
            let is_constructor = !is_static && plain_name == Some(atoms::CONSTRUCTOR);
            let mut kind = match accessor {
                PropKind::Get => MethodKind::Get,
                PropKind::Set => MethodKind::Set,
                PropKind::Init => MethodKind::Method,
            };
            let mut scope_flags = 0;
            let mut function_flags = match accessor {
                PropKind::Get => FunctionFlags::GETTER,
                PropKind::Set => FunctionFlags::SETTER,
                PropKind::Init => FunctionFlags::default(),
            };
            if is_constructor {
                if accessor != PropKind::Init || is_generator || is_async {
                    return self.fail(
                        key_span,
                        "A class constructor cannot be an accessor, a generator or an async method",
                    );
                }
                if *has_constructor {
                    return self.fail(key_span, "A class may have only one constructor");
                }
                *has_constructor = true;
                kind = MethodKind::Constructor;
                function_flags.insert(FunctionFlags::CLASS_CONSTRUCTOR);
                if has_superclass {
                    scope_flags = SC_DIRECT_SUPER;
                    function_flags.insert(FunctionFlags::DERIVED_CONSTRUCTOR);
                }
            } else if is_static && plain_name == Some(atoms::PROTOTYPE) {
                return self.fail(
                    key_span,
                    "Classes cannot have a static member named 'prototype'",
                );
            }
            if let Some(name) = private_name {
                let code = match accessor {
                    PropKind::Init => None,
                    PropKind::Get => Some(u8::from(is_static) << 1),
                    PropKind::Set => Some((u8::from(is_static) << 1) | 1),
                };
                self.declare_private_name(name, code, key_span)?;
            }
            let value = self.parse_method(
                is_async,
                is_generator,
                accessor,
                scope_flags,
                function_flags,
            )?;
            return Ok(self.node(
                NodeKind::ClassMethod {
                    key,
                    value,
                    kind,
                    is_static,
                    computed,
                },
                start,
                self.prev_end,
            ));
        }

        // A field.
        if plain_name == Some(atoms::CONSTRUCTOR) {
            return self.fail(key_span, "Classes cannot have a field named 'constructor'");
        }
        if is_static && plain_name == Some(atoms::PROTOTYPE) {
            return self.fail(
                key_span,
                "Classes cannot have a static member named 'prototype'",
            );
        }
        if let Some(name) = private_name {
            self.declare_private_name(name, None, key_span)?;
        }
        let mut value = None;
        if self.eat(Eq) {
            // The initializer is evaluated like a method body.
            let saved = self.enter_function(SC_FIELD_INIT | SC_SUPER);
            value = Some(self.parse_assign(ForInit::No)?);
            self.exit_function(saved);
        }
        self.semicolon()?;
        Ok(self.node(
            NodeKind::ClassField {
                key,
                value,
                is_static,
                computed,
            },
            start,
            self.prev_end,
        ))
    }

    /// `static { ... }`; the current token is `{`.
    fn parse_static_block(&mut self, start: u32) -> PResult<NodeId> {
        self.advance();
        let saved = self.enter_function(SC_STATIC_BLOCK | SC_SUPER);
        let mark = self.scratch.len();
        while !self.at(TokenKind::RBrace) {
            if self.at(TokenKind::Eof) {
                return self.unexpected();
            }
            let stmt = self.parse_statement(StmtCtx::List)?;
            self.scratch.push(stmt);
        }
        self.advance();
        self.exit_function(saved);
        let body = self.finish_list(mark);
        Ok(self.node(NodeKind::StaticBlock { body }, start, self.prev_end))
    }
}
