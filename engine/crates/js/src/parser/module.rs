//! Import and export declarations (ECMA-262 16.2).

use super::expr::FnKind;
use super::scope::Bind;
use super::stmt::StmtCtx;
use super::{ForInit, PResult, Parser};
use crate::ast::{NodeId, NodeKind, NodeList, Span};
use crate::atom::{Atom, atoms};
use crate::token::TokenKind;

impl Parser<'_> {
    /// ModuleExportName: an IdentifierName or a well-formed string literal.
    /// Returns the name, its span and whether it was a string.
    fn parse_module_export_name(&mut self) -> PResult<(Atom, Span, bool)> {
        let tok = self.tok;
        let span = self.tok_span();
        if tok.kind == TokenKind::String {
            if self.lx.atoms.has_lone_surrogate(tok.atom) {
                return self.fail(span, "An export name cannot contain a lone surrogate");
            }
            self.advance();
            return Ok((tok.atom, span, true));
        }
        if tok.kind.is_identifier_name() {
            self.advance();
            return Ok((tok.atom, span, false));
        }
        self.unexpected()
    }

    /// The module specifier string and optional `with { ... }` attributes.
    fn parse_module_request(&mut self) -> PResult<NodeId> {
        use TokenKind::*;
        if !self.at(String) {
            return self.fail(self.tok_span(), "Expected a module specifier string");
        }
        let start = self.tok.start;
        let source = self.tok.atom;
        self.advance();
        let mut attributes = NodeList::EMPTY;
        if self.eat(With) {
            self.expect(LBrace)?;
            let mark = self.scratch.len();
            while !self.at(RBrace) {
                let key_tok = self.tok;
                if !(key_tok.kind == String || key_tok.kind.is_identifier_name()) {
                    return self.unexpected();
                }
                for i in mark..self.scratch.len() {
                    if matches!(self.kind(self.scratch[i]), NodeKind::ImportAttribute { key, .. } if key == key_tok.atom)
                    {
                        return self.fail(self.tok_span(), "Duplicate import attribute key");
                    }
                }
                self.advance();
                self.expect(Colon)?;
                if !self.at(String) {
                    return self.fail(self.tok_span(), "Import attribute values must be strings");
                }
                let value = self.tok.atom;
                self.advance();
                let attribute = self.node(
                    NodeKind::ImportAttribute {
                        key: key_tok.atom,
                        value,
                    },
                    key_tok.start,
                    self.prev_end,
                );
                self.scratch.push(attribute);
                if !self.at(RBrace) {
                    self.expect(Comma)?;
                }
            }
            self.advance();
            attributes = self.finish_list(mark);
        }
        Ok(self.node(
            NodeKind::ModuleRequest { source, attributes },
            start,
            self.prev_end,
        ))
    }

    /// `import ... from "mod";`; the current token is `import`.
    pub(crate) fn parse_import_declaration(&mut self) -> PResult<NodeId> {
        use TokenKind::*;
        let start = self.tok.start;
        self.advance();
        let mark = self.scratch.len();
        if self.at(String) {
            let request = self.parse_module_request()?;
            self.semicolon()?;
            return Ok(self.node(
                NodeKind::ImportDecl {
                    specifiers: NodeList::EMPTY,
                    request,
                },
                start,
                self.prev_end,
            ));
        }
        let mut need_more = true;
        if matches!(self.tok.kind, Ident | EscapedKeyword) {
            let (local, span) = self.parse_binding_name()?;
            self.declare(local, Bind::Lexical, span)?;
            let spec = self.node(NodeKind::ImportDefault { local }, span.start, span.end);
            self.scratch.push(spec);
            need_more = self.eat(Comma);
        }
        if need_more {
            if self.at(Star) {
                let spec_start = self.tok.start;
                self.advance();
                self.expect_contextual(atoms::AS)?;
                let (local, span) = self.parse_binding_name()?;
                self.declare(local, Bind::Lexical, span)?;
                let spec = self.node(NodeKind::ImportNamespace { local }, spec_start, span.end);
                self.scratch.push(spec);
            } else if self.at(LBrace) {
                self.advance();
                while !self.at(RBrace) {
                    let name_tok = self.tok;
                    let (imported, imported_span, is_string) = self.parse_module_export_name()?;
                    let (local, local_span) = if self.eat_contextual(atoms::AS) {
                        self.parse_binding_name()?
                    } else {
                        // `import { a }`: the imported name is also the binding.
                        if is_string || name_tok.kind != Ident {
                            return self.fail(imported_span, "This import needs an 'as' binding");
                        }
                        self.check_binding_name(imported, imported_span)?;
                        (imported, imported_span)
                    };
                    self.declare(local, Bind::Lexical, local_span)?;
                    let spec = self.node(
                        NodeKind::ImportNamed { imported, local },
                        imported_span.start,
                        local_span.end,
                    );
                    self.scratch.push(spec);
                    if !self.at(RBrace) {
                        self.expect(Comma)?;
                    }
                }
                self.advance();
            } else {
                return self.unexpected();
            }
        }
        self.expect_contextual(atoms::FROM)?;
        let request = self.parse_module_request()?;
        self.semicolon()?;
        let specifiers = self.finish_list(mark);
        Ok(self.node(
            NodeKind::ImportDecl {
                specifiers,
                request,
            },
            start,
            self.prev_end,
        ))
    }

    fn add_export(&mut self, name: Atom, span: Span) -> PResult<()> {
        if self.exported.get(name) != 0 {
            let message = format!("Duplicate export '{}'", self.atom_text(name));
            return self.fail(span, message);
        }
        self.exported.add(name, 1);
        Ok(())
    }

    /// `export ...`; the current token is `export`.
    pub(crate) fn parse_export_declaration(&mut self) -> PResult<NodeId> {
        use TokenKind::*;
        let start = self.tok.start;
        self.advance();
        match self.tok.kind {
            Star => {
                self.advance();
                let mut exported = None;
                if self.eat_contextual(atoms::AS) {
                    let (name, span, _) = self.parse_module_export_name()?;
                    self.add_export(name, span)?;
                    exported = Some(name);
                }
                self.expect_contextual(atoms::FROM)?;
                let request = self.parse_module_request()?;
                self.semicolon()?;
                Ok(self.node(
                    NodeKind::ExportAll { exported, request },
                    start,
                    self.prev_end,
                ))
            }
            Default => {
                let default_span = self.tok_span();
                self.advance();
                self.add_export(atoms::DEFAULT, default_span)?;
                let declaration = match self.tok.kind {
                    Function => {
                        let function_start = self.tok.start;
                        self.advance();
                        self.parse_function(function_start, FnKind::DefaultExport, false)?
                    }
                    Class => self.parse_class(true, true)?,
                    _ => {
                        let is_async_function = self.is_contextual(atoms::ASYNC) && {
                            let next = self.peek();
                            next.kind == Function && !next.newline_before()
                        };
                        if is_async_function {
                            let function_start = self.tok.start;
                            self.advance();
                            self.advance();
                            self.parse_function(function_start, FnKind::DefaultExport, true)?
                        } else {
                            let expr = self.parse_assign(ForInit::No)?;
                            self.semicolon()?;
                            expr
                        }
                    }
                };
                Ok(self.node(
                    NodeKind::ExportDefault { declaration },
                    start,
                    self.prev_end,
                ))
            }
            LBrace => {
                self.advance();
                let mark = self.scratch.len();
                // Local names, to be validated if this is not a re-export.
                let mut locals: Vec<(Atom, Span, bool)> = Vec::new();
                while !self.at(RBrace) {
                    let name_tok = self.tok;
                    let (local, local_span, is_string) = self.parse_module_export_name()?;
                    let (exported, exported_span) = if self.eat_contextual(atoms::AS) {
                        let (name, span, _) = self.parse_module_export_name()?;
                        (name, span)
                    } else {
                        (local, local_span)
                    };
                    self.add_export(exported, exported_span)?;
                    locals.push((local, local_span, !is_string && name_tok.kind == Ident));
                    let spec = self.node(
                        NodeKind::ExportSpecifier { local, exported },
                        local_span.start,
                        exported_span.end,
                    );
                    self.scratch.push(spec);
                    if !self.at(RBrace) {
                        self.expect(Comma)?;
                    }
                }
                self.advance();
                let mut request = None;
                if self.eat_contextual(atoms::FROM) {
                    request = Some(self.parse_module_request()?);
                } else {
                    for (local, span, is_identifier) in locals {
                        if !is_identifier {
                            return self
                                .fail(span, "An exported local binding must be an identifier");
                        }
                        self.check_reserved(local, span)?;
                        self.pending_exports.push((local, span));
                    }
                }
                self.semicolon()?;
                let specifiers = self.finish_list(mark);
                Ok(self.node(
                    NodeKind::ExportNamed {
                        specifiers,
                        request,
                    },
                    start,
                    self.prev_end,
                ))
            }
            Var | Const | Function | Class | Ident => {
                if self.at(Ident) {
                    let is_declaration = self.is_contextual(atoms::LET)
                        || (self.is_contextual(atoms::ASYNC) && {
                            let next = self.peek();
                            next.kind == Function && !next.newline_before()
                        });
                    if !is_declaration {
                        return self.unexpected();
                    }
                }
                let declaration = self.parse_statement(StmtCtx::List)?;
                let mut names = Vec::new();
                match self.kind(declaration) {
                    NodeKind::VarDecl { declarations, .. } => {
                        for i in 0..self.list_len(declarations) {
                            if let NodeKind::Declarator { target, .. } =
                                self.kind(self.list_get(declarations, i))
                            {
                                self.collect_bound_names(target, &mut names);
                            }
                        }
                    }
                    NodeKind::FunctionDecl(id) => {
                        if let Some(name) = self.function_name(id) {
                            names.push((name, self.span(declaration)));
                        }
                    }
                    NodeKind::ClassDecl {
                        name: Some(name), ..
                    } => self.collect_bound_names(name, &mut names),
                    _ => {
                        return self.fail(
                            self.span(declaration),
                            "Expected a declaration after 'export'",
                        );
                    }
                }
                for (name, span) in names {
                    self.add_export(name, span)?;
                }
                Ok(self.node(NodeKind::ExportDecl { declaration }, start, self.prev_end))
            }
            _ => self.unexpected(),
        }
    }

    /// Every `export { name }` without `from` must name a top-level binding.
    pub(crate) fn check_pending_exports(&mut self) -> PResult<()> {
        let pending = std::mem::take(&mut self.pending_exports);
        for (name, span) in pending {
            if !self.top_level_declares(name) {
                let message = format!(
                    "Export '{}' is not defined in the module",
                    self.atom_text(name)
                );
                return self.fail(span, message);
            }
        }
        Ok(())
    }
}
