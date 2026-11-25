//! Scope tracking for the declaration early errors: duplicate lexical
//! declarations, clashes between `var` and lexical names, and the context
//! questions (`in a generator?`, `may use super?`) that identifier and
//! keyword checks ask.

use super::{Abort, LabelKind, PResult, Parser, PrivateScope};
use crate::ast::{FunctionFlags, Span};
use crate::atom::Atom;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

pub(crate) const SC_TOP: u16 = 1;
pub(crate) const SC_FUNCTION: u16 = 1 << 1;
pub(crate) const SC_ASYNC: u16 = 1 << 2;
pub(crate) const SC_GENERATOR: u16 = 1 << 3;
pub(crate) const SC_ARROW: u16 = 1 << 4;
/// Catch clause whose parameter is a plain identifier (Annex B.3.4).
pub(crate) const SC_SIMPLE_CATCH: u16 = 1 << 5;
/// `super.x` is allowed (methods, field initializers, static blocks).
pub(crate) const SC_SUPER: u16 = 1 << 6;
/// `super()` is allowed (constructor of a derived class).
pub(crate) const SC_DIRECT_SUPER: u16 = 1 << 7;
pub(crate) const SC_STATIC_BLOCK: u16 = 1 << 8;
pub(crate) const SC_FIELD_INIT: u16 = 1 << 9;
/// `new.target` is allowed although this is not a function scope: the top
/// level of eval code that a function evaluates (19.2.1.1).
pub(crate) const SC_NEW_TARGET: u16 = 1 << 10;
/// `arguments` is forbidden: the top level of eval code that a class field
/// initializer evaluates (19.2.1.1, ContainsArguments).
pub(crate) const SC_NO_ARGUMENTS: u16 = 1 << 11;
/// Scopes that collect `var` declarations.
pub(crate) const SC_VAR: u16 = SC_TOP | SC_FUNCTION | SC_STATIC_BLOCK;

pub(crate) fn function_scope_flags(is_async: bool, is_generator: bool) -> u16 {
    SC_FUNCTION | if is_async { SC_ASYNC } else { 0 } | if is_generator { SC_GENERATOR } else { 0 }
}

/// How a name is being introduced.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Bind {
    Var,
    Lexical,
    /// Function declaration in sloppy code (Annex B.3.2 duplicates allowed).
    Function,
    /// Plain-identifier catch parameter.
    SimpleCatch,
}

const N_VAR: u8 = 1;
const N_LEXICAL: u8 = 2;
const N_FUNCTION: u8 = 4;

#[derive(Default)]
pub(crate) struct AtomHasher(u64);

impl Hasher for AtomHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    }

    fn write_u32(&mut self, i: u32) {
        self.0 = u64::from(i).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
}

/// Small map from names to declaration bits: a linear list while short, a
/// hash map once it grows.
#[derive(Default)]
pub(crate) struct NameMap {
    small: Vec<(Atom, u8)>,
    big: HashMap<Atom, u8, BuildHasherDefault<AtomHasher>>,
}

const SMALL_LIMIT: usize = 16;

impl NameMap {
    pub(crate) fn get(&self, name: Atom) -> u8 {
        if self.big.is_empty() {
            self.small
                .iter()
                .find(|(n, _)| *n == name)
                .map_or(0, |(_, bits)| *bits)
        } else {
            self.big.get(&name).copied().unwrap_or(0)
        }
    }

    pub(crate) fn add(&mut self, name: Atom, bits: u8) {
        if !self.big.is_empty() {
            *self.big.entry(name).or_insert(0) |= bits;
            return;
        }
        if let Some(entry) = self.small.iter_mut().find(|(n, _)| *n == name) {
            entry.1 |= bits;
            return;
        }
        self.small.push((name, bits));
        if self.small.len() > SMALL_LIMIT {
            self.big.extend(self.small.drain(..));
        }
    }

    pub(crate) fn clear(&mut self) {
        self.small.clear();
        self.big.clear();
    }
}

pub(crate) struct Scope {
    pub flags: u16,
    names: NameMap,
    /// Name of the parameter of a simple catch clause.
    catch_param: Option<Atom>,
    /// `FunctionFlags` bits observed in this function scope.
    pub uses: u16,
}

impl Parser<'_> {
    pub(crate) fn enter_scope(&mut self, flags: u16) {
        let names = self.free_maps.pop().unwrap_or_default();
        self.scopes.push(Scope {
            flags,
            names,
            catch_param: None,
            uses: 0,
        });
    }

    pub(crate) fn exit_scope(&mut self) -> u16 {
        match self.scopes.pop() {
            Some(mut scope) => {
                scope.names.clear();
                if self.free_maps.len() < 64 {
                    self.free_maps.push(scope.names);
                }
                scope.uses
            }
            None => 0,
        }
    }

    /// Flags of the nearest scope that owns `var` declarations or is a class
    /// field initializer: the function-like context of the current position.
    fn var_scope_flags(&self) -> u16 {
        for scope in self.scopes.iter().rev() {
            if scope.flags & (SC_VAR | SC_FIELD_INIT) != 0 {
                return scope.flags;
            }
        }
        SC_TOP
    }

    /// Flags of the nearest scope that binds `this`: like `var_scope_flags`
    /// but looking through arrow functions.
    fn this_scope_flags(&self) -> u16 {
        for scope in self.scopes.iter().rev() {
            if scope.flags & (SC_VAR | SC_FIELD_INIT) != 0 && scope.flags & SC_ARROW == 0 {
                return scope.flags;
            }
        }
        SC_TOP
    }

    pub(crate) fn in_function(&self) -> bool {
        self.var_scope_flags() & SC_FUNCTION != 0
    }

    pub(crate) fn in_generator(&self) -> bool {
        self.var_scope_flags() & SC_GENERATOR != 0
    }

    pub(crate) fn in_async(&self) -> bool {
        self.var_scope_flags() & SC_ASYNC != 0
    }

    pub(crate) fn in_static_block(&self) -> bool {
        self.var_scope_flags() & SC_STATIC_BLOCK != 0
    }

    /// Is `await` an operator here?
    pub(crate) fn can_await(&self) -> bool {
        for scope in self.scopes.iter().rev() {
            if scope.flags & (SC_STATIC_BLOCK | SC_FIELD_INIT) != 0 {
                return false;
            }
            if scope.flags & SC_FUNCTION != 0 {
                return scope.flags & SC_ASYNC != 0;
            }
        }
        self.is_module
    }

    /// Inside a class field initializer or static block, or in eval code
    /// called from one, where `arguments` is forbidden. Arrow functions do
    /// not hide the initializer.
    pub(crate) fn in_class_initializer(&self) -> bool {
        self.this_scope_flags() & (SC_FIELD_INIT | SC_STATIC_BLOCK | SC_NO_ARGUMENTS) != 0
    }

    pub(crate) fn allow_super_property(&self) -> bool {
        self.this_scope_flags() & SC_SUPER != 0
    }

    pub(crate) fn allow_super_call(&self) -> bool {
        self.this_scope_flags() & SC_DIRECT_SUPER != 0
    }

    pub(crate) fn allow_new_target(&self) -> bool {
        self.this_scope_flags() & (SC_FUNCTION | SC_STATIC_BLOCK | SC_FIELD_INIT | SC_NEW_TARGET)
            != 0
    }

    pub(crate) fn at_top_level(&self) -> bool {
        self.scopes.len() == 1
    }

    /// Records that the enclosing function uses `this`-like state or
    /// `arguments`: on every arrow function on the way out and on the first
    /// ordinary function.
    pub(crate) fn mark_function_use(&mut self, flag: FunctionFlags) {
        for scope in self.scopes.iter_mut().rev() {
            if scope.flags & SC_FUNCTION != 0 {
                scope.uses |= flag.0;
                if scope.flags & SC_ARROW == 0 {
                    break;
                }
            }
        }
    }

    /// Records a direct `eval` call on every enclosing function.
    pub(crate) fn mark_direct_eval(&mut self) {
        for scope in self.scopes.iter_mut().rev() {
            if scope.flags & SC_FUNCTION != 0 {
                scope.uses |= FunctionFlags::DIRECT_EVAL.0;
            }
        }
    }

    /// Function declarations behave like `var` at the top of functions and
    /// scripts, and like `let` in blocks and at the top of modules.
    fn functions_as_var(&self, index: usize) -> bool {
        let flags = self.scopes[index].flags;
        flags & SC_FUNCTION != 0 || (!self.is_module && flags & SC_TOP != 0)
    }

    /// How a function declaration named here binds its name.
    pub(crate) fn function_bind_kind(&self, is_async: bool, is_generator: bool) -> Bind {
        if self.strict || is_async || is_generator {
            if self.functions_as_var(self.scopes.len() - 1) {
                Bind::Var
            } else {
                Bind::Lexical
            }
        } else {
            Bind::Function
        }
    }

    /// Declares `name` in the current scope, reporting redeclarations.
    pub(crate) fn declare(&mut self, name: Atom, bind: Bind, span: Span) -> PResult<()> {
        let Some(top) = self.scopes.len().checked_sub(1) else {
            return Err(Abort);
        };
        let mut redeclared = false;
        match bind {
            Bind::Lexical => {
                let scope = &mut self.scopes[top];
                redeclared = scope.names.get(name) != 0;
                scope.names.add(name, N_LEXICAL);
            }
            Bind::SimpleCatch => {
                let scope = &mut self.scopes[top];
                scope.names.add(name, N_LEXICAL);
                scope.catch_param = Some(name);
            }
            Bind::Function => {
                let as_var = self.functions_as_var(top);
                let scope = &mut self.scopes[top];
                let bits = scope.names.get(name);
                redeclared = if as_var {
                    bits & N_LEXICAL != 0
                } else {
                    bits & (N_LEXICAL | N_VAR) != 0
                };
                scope.names.add(name, N_FUNCTION);
            }
            Bind::Var => {
                for index in (0..=top).rev() {
                    let as_var = self.functions_as_var(index);
                    let scope = &mut self.scopes[index];
                    let bits = scope.names.get(name);
                    let shadows_catch_param =
                        scope.flags & SC_SIMPLE_CATCH != 0 && scope.catch_param == Some(name);
                    if (bits & N_LEXICAL != 0 && !shadows_catch_param)
                        || (!as_var && bits & N_FUNCTION != 0)
                    {
                        redeclared = true;
                        break;
                    }
                    scope.names.add(name, N_VAR);
                    if scope.flags & SC_VAR != 0 {
                        break;
                    }
                }
            }
        }
        if redeclared {
            let message = format!(
                "Identifier '{}' has already been declared",
                self.atom_text(name)
            );
            return self.fail(span, message);
        }
        Ok(())
    }

    /// Declares a formal parameter, remembering the first duplicate.
    pub(crate) fn declare_param(&mut self, name: Atom, span: Span) -> PResult<()> {
        if let Some(scope) = self.scopes.last()
            && scope.names.get(name) & N_VAR != 0
            && self.dup_param.is_none()
        {
            self.dup_param = Some(span);
        }
        self.declare(name, Bind::Var, span)
    }

    /// Is `name` declared at the top level of the module?
    pub(crate) fn top_level_declares(&self, name: Atom) -> bool {
        self.scopes.first().is_some_and(|s| s.names.get(name) != 0)
    }

    // ----- labels -----

    pub(crate) fn push_loop_label(&mut self, kind: LabelKind) {
        self.labels.push(super::Label {
            name: None,
            kind,
            stmt_start: u32::MAX,
        });
    }

    pub(crate) fn find_label(&self, name: Atom) -> bool {
        self.labels[self.label_base..]
            .iter()
            .any(|l| l.name == Some(name))
    }

    /// Pushes a label for the statement starting at `label_start` whose body
    /// starts at the current token and has kind `kind`.
    pub(crate) fn push_label(&mut self, name: Atom, label_start: u32, kind: LabelKind) {
        let body_start = self.tok.start;
        // Labels stacked on the same statement all take its kind.
        let base = self.label_base;
        for label in self.labels[base..].iter_mut().rev() {
            if label.stmt_start == label_start {
                label.stmt_start = body_start;
                label.kind = kind;
            } else {
                break;
            }
        }
        self.labels.push(super::Label {
            name: Some(name),
            kind,
            stmt_start: body_start,
        });
    }

    /// Is there a target for `break` (or `continue`) with the given label?
    pub(crate) fn has_jump_target(&self, label: Option<Atom>, is_break: bool) -> bool {
        for l in &self.labels[self.label_base..] {
            if label.is_none() || l.name == label {
                if l.kind != LabelKind::Plain && (is_break || l.kind == LabelKind::Loop) {
                    return true;
                }
                if label.is_some() && is_break {
                    return true;
                }
            }
        }
        false
    }

    // ----- private names -----

    pub(crate) fn enter_class_body(&mut self) {
        self.private_scopes.push(PrivateScope::default());
    }

    /// Resolves the private names used in the class body that just ended.
    pub(crate) fn exit_class_body(&mut self) -> PResult<()> {
        let Some(scope) = self.private_scopes.pop() else {
            return Ok(());
        };
        for (name, span) in scope.used {
            if scope.declared.iter().any(|(n, _)| *n == name) {
                continue;
            }
            match self.private_scopes.last_mut() {
                Some(parent) => parent.used.push((name, span)),
                None => {
                    let message = format!(
                        "Private name '#{}' must be declared in an enclosing class",
                        self.atom_text(name)
                    );
                    return self.fail(span, message);
                }
            }
        }
        Ok(())
    }

    /// Records a reference to `#name`.
    pub(crate) fn use_private_name(&mut self, name: Atom, span: Span) -> PResult<()> {
        match self.private_scopes.last_mut() {
            Some(scope) => {
                scope.used.push((name, span));
                Ok(())
            }
            None => {
                let message = format!(
                    "Private name '#{}' must be declared in an enclosing class",
                    self.atom_text(name)
                );
                self.fail(span, message)
            }
        }
    }

    /// Declares `#name` in the current class body. `accessor` is 0 for
    /// fields and methods, or a getter/setter code: bit 0 set for setters,
    /// bit 1 set for static.
    pub(crate) fn declare_private_name(
        &mut self,
        name: Atom,
        accessor: Option<u8>,
        span: Span,
    ) -> PResult<()> {
        const PLAIN: u8 = 0xFF;
        let state = match accessor {
            Some(code) => code & 3,
            None => PLAIN,
        };
        let Some(scope) = self.private_scopes.last_mut() else {
            return Ok(());
        };
        if let Some(entry) = scope.declared.iter_mut().find(|(n, _)| *n == name) {
            // A getter and a setter of the same staticness may share a name.
            let complementary = entry.1 != PLAIN && state != PLAIN && entry.1 ^ state == 1;
            if complementary {
                entry.1 = PLAIN;
                return Ok(());
            }
            let message = format!(
                "Private name '#{}' has already been declared",
                self.atom_text(name)
            );
            return self.fail(span, message);
        }
        scope.declared.push((name, state));
        Ok(())
    }
}
