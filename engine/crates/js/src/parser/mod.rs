//! Recursive-descent parser for scripts and modules (ECMA-262 clauses 13-16
//! and Annex B.3), with the static-semantics early errors.
//!
//! The parser stops at the first error. Recursion is bounded by an explicit
//! depth counter and by a budget of call-stack bytes (see [`Parser::enter`]).

mod class;
mod expr;
mod module;
mod pattern;
mod scope;
mod stmt;

use crate::ast::{
    FuncId, FunctionData, Node, NodeId, NodeKind, NodeList, Program, SourceKind, Span,
};
use crate::atom::{Atom, atoms};
use crate::lexer::Lexer;
use crate::token::{Token, TokenKind};
use crate::{DynamicFunctionKind, EvalContext, SyntaxError};
use scope::{NameMap, Scope};

/// What the source text is parsed as.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Goal {
    /// A Script or a Module.
    Program(SourceKind),
    /// The Script given to `eval` (19.2.1.1 PerformEval): the context of the
    /// call decides whether `new.target`, `super` and `arguments` may occur.
    Eval(EvalContext),
    /// The three texts of 20.2.1.1.1 CreateDynamicFunction: the parameters
    /// alone (FormalParameters), the body alone (FunctionBody) and the
    /// function expression assembled from them. The first two only check;
    /// their tree is an empty Script.
    DynamicParams(DynamicFunctionKind),
    DynamicBody(DynamicFunctionKind),
    DynamicFunction(DynamicFunctionKind),
}

/// Marker for "an error has been recorded in `Parser::error`".
#[derive(Clone, Copy, Debug)]
pub(crate) struct Abort;

pub(crate) type PResult<T> = Result<T, Abort>;

/// Whether an expression is the head of a `for` statement, where the `in`
/// operator is not available.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ForInit {
    No,
    Yes,
    /// Head of `for await (...)`.
    Await,
}

/// Errors that are only errors if a parsed literal turns out not to be a
/// destructuring pattern (the cover grammars of 13.2.5 and 13.15.5).
#[derive(Clone, Copy, Default)]
pub(crate) struct Refs {
    /// Position of a `{ a = 1 }` shorthand initializer.
    pub shorthand_assign: Option<u32>,
    /// Position of a second `__proto__: v` in an object literal.
    pub double_proto: Option<u32>,
}

impl Refs {
    /// Keep the pending errors of `earlier` in preference to newer ones.
    fn merge_earlier(&mut self, earlier: Refs) {
        if earlier.shorthand_assign.is_some() {
            self.shorthand_assign = earlier.shorthand_assign;
        }
        if earlier.double_proto.is_some() {
            self.double_proto = earlier.double_proto;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LabelKind {
    Plain,
    Loop,
    Switch,
}

#[derive(Clone, Copy)]
pub(crate) struct Label {
    /// `None` for the implicit entry of a loop or switch.
    name: Option<Atom>,
    kind: LabelKind,
    stmt_start: u32,
}

/// Private names declared and referenced in one class body.
#[derive(Default)]
pub(crate) struct PrivateScope {
    declared: Vec<(Atom, u8)>,
    used: Vec<(Atom, Span)>,
}

pub(crate) struct Parser<'a> {
    pub(crate) lx: Lexer<'a>,
    pub(crate) src: &'a str,
    /// The current token.
    pub(crate) tok: Token,
    /// End offset of the previously consumed token.
    pub(crate) prev_end: u32,

    nodes: Vec<Node>,
    lists: Vec<NodeId>,
    functions: Vec<FunctionData>,
    /// Stack of child ids for lists under construction.
    scratch: Vec<NodeId>,

    pub(crate) error: Option<SyntaxError>,
    /// The error was the stack budget, not the depth limit or a real syntax
    /// error: the same parse may succeed on a larger stack.
    pub(crate) stack_exhausted: bool,
    depth: u32,
    limits: Limits,
    /// Address of a local variable in `parse_program`'s frame.
    stack_base: usize,
    /// Greatest depth and call-stack use seen, for calibration.
    pub(crate) stats: NestingStats,

    goal: Goal,
    is_module: bool,
    strict: bool,

    scopes: Vec<Scope>,
    free_maps: Vec<NameMap>,
    /// Labels of all enclosing functions; those of the current function
    /// start at `label_base`.
    labels: Vec<Label>,
    label_base: usize,
    private_scopes: Vec<PrivateScope>,

    /// Position of the first `yield` / `await` expression, or `await` used as
    /// an identifier, since the enclosing function or candidate arrow
    /// parameter list began.
    yield_pos: Option<u32>,
    await_pos: Option<u32>,
    await_ident_pos: Option<u32>,
    /// Token offset at which an arrow function may start.
    potential_arrow_at: Option<u32>,
    potential_arrow_in_for_await: bool,
    /// First duplicated parameter name of the function being parsed.
    dup_param: Option<Span>,

    exported: NameMap,
    /// Local names in `export { a }` that must be declared by the module.
    pending_exports: Vec<(Atom, Span)>,
}

/// Bounds on recursion.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    /// Greatest allowed nesting depth, in calls of [`Parser::enter`].
    pub max_depth: u32,
    /// Greatest allowed use of the call stack, in bytes.
    pub max_stack_bytes: usize,
}

/// How deep a parse went.
#[derive(Clone, Copy, Debug, Default)]
pub struct NestingStats {
    /// Greatest nesting depth reached.
    pub depth: u32,
    /// Greatest call-stack use observed, in bytes.
    pub stack_bytes: usize,
}

/// Approximate address of the top of the call stack.
#[inline(always)]
fn stack_pointer() -> usize {
    let marker = 0u8;
    std::hint::black_box(&marker) as *const u8 as usize
}

impl<'a> Parser<'a> {
    pub(crate) fn new(src: &'a str, goal: Goal, limits: Limits) -> Parser<'a> {
        let is_module = matches!(goal, Goal::Program(SourceKind::Module));
        // Eval code called from strict code is strict (11.2.2).
        let strict = is_module || matches!(goal, Goal::Eval(context) if context.strict);
        let mut parser = Parser {
            lx: Lexer::new(src, is_module),
            src,
            tok: Token::new(TokenKind::Eof, 0, 0),
            prev_end: 0,
            nodes: Vec::new(),
            lists: Vec::new(),
            functions: Vec::new(),
            scratch: Vec::new(),
            error: None,
            stack_exhausted: false,
            depth: 0,
            limits,
            stack_base: 0,
            stats: NestingStats::default(),
            goal,
            is_module,
            strict,
            scopes: Vec::new(),
            free_maps: Vec::new(),
            labels: Vec::new(),
            label_base: 0,
            private_scopes: Vec::new(),
            yield_pos: None,
            await_pos: None,
            await_ident_pos: None,
            potential_arrow_at: None,
            potential_arrow_in_for_await: false,
            dup_param: None,
            exported: NameMap::default(),
            pending_exports: Vec::new(),
        };
        parser.nodes.push(Node {
            span: Span::default(),
            kind: NodeKind::Invalid,
        });
        parser
    }

    /// Seeds the outer private scope with private names from enclosing classes
    /// for direct `eval` (ECMA-262 19.2.1.1 step 11).
    pub(crate) fn seed_private_names(&mut self, names: &[String]) {
        if names.is_empty() {
            return;
        }
        self.enter_class_body();
        if let Some(scope) = self.private_scopes.last_mut() {
            for name in names {
                let atom = self.lx.atoms.intern(name);
                if !scope.declared.iter().any(|(n, _)| *n == atom) {
                    scope.declared.push((atom, 0xFF));
                }
            }
        }
    }

    /// Parses the whole source. An error comes with a flag telling whether
    /// it was the stack budget, and both outcomes with the nesting statistics.
    pub(crate) fn parse_program(mut self) -> (Result<Program, (SyntaxError, bool)>, NestingStats) {
        self.stack_base = stack_pointer();
        let result = self.parse_root();
        let stats = self.stats;
        (self.finish(result), stats)
    }

    fn finish(mut self, result: PResult<(NodeId, bool)>) -> Result<Program, (SyntaxError, bool)> {
        match result {
            Ok((root, strict)) if self.error.is_none() => {
                self.nodes.shrink_to_fit();
                self.lists.shrink_to_fit();
                self.functions.shrink_to_fit();
                Ok(Program {
                    kind: if self.is_module {
                        SourceKind::Module
                    } else {
                        SourceKind::Script
                    },
                    root,
                    strict,
                    nodes: self.nodes,
                    lists: self.lists,
                    functions: self.functions,
                    atoms: self.lx.atoms,
                })
            }
            _ => {
                let error = self.error.take().unwrap_or_else(|| SyntaxError {
                    span: Span::new(self.tok.start, self.tok.end),
                    message: "Syntax error".to_string(),
                });
                Err((error, self.stack_exhausted))
            }
        }
    }

    fn parse_root(&mut self) -> PResult<(NodeId, bool)> {
        self.advance();
        let mut top = scope::SC_TOP;
        match self.goal {
            Goal::Program(_) => {}
            Goal::Eval(context) => {
                // The checks PerformEval makes on the ScriptBody (in earlier
                // editions the "Additional Early Error Rules" of 19.2.1.1.1
                // and after): what a plain script forbids at its top level,
                // eval code may use where the calling code may. Arrow
                // functions in the eval code see these flags through
                // `this_scope_flags`; ordinary functions have flags of
                // their own.
                if context.in_function {
                    top |= scope::SC_NEW_TARGET;
                }
                if context.in_method {
                    top |= scope::SC_SUPER;
                }
                if context.in_derived_constructor {
                    top |= scope::SC_DIRECT_SUPER;
                }
                if context.in_class_field_initializer {
                    top |= scope::SC_NO_ARGUMENTS;
                }
            }
            Goal::DynamicParams(kind) => {
                self.enter_scope(top);
                self.parse_dynamic_params(kind)?;
                return Ok((self.empty_script(), false));
            }
            Goal::DynamicBody(kind) => {
                self.enter_scope(top);
                self.parse_dynamic_body(kind)?;
                return Ok((self.empty_script(), false));
            }
            Goal::DynamicFunction(kind) => {
                self.enter_scope(top);
                let statement = self.parse_dynamic_function(kind)?;
                let mark = self.scratch.len();
                self.scratch.push(statement);
                let body = self.finish_list(mark);
                let end = self.src.len() as u32;
                return Ok((self.node(NodeKind::Script { body }, 0, end), false));
            }
        }
        self.enter_scope(top);
        let mark = self.scratch.len();
        self.parse_directives(None)?;
        let strict = self.strict;
        while self.tok.kind != TokenKind::Eof {
            let stmt = self.parse_statement(stmt::StmtCtx::List)?;
            self.scratch.push(stmt);
        }
        if self.is_module {
            self.check_pending_exports()?;
        }
        if !self.private_scopes.is_empty() {
            self.exit_class_body()?;
        }
        let body = self.finish_list(mark);
        let end = self.src.len() as u32;
        let kind = if self.is_module {
            NodeKind::Module { body }
        } else {
            NodeKind::Script { body }
        };
        Ok((self.node(kind, 0, end), strict))
    }

    /// The root of a parse that only checks its text.
    fn empty_script(&mut self) -> NodeId {
        let end = self.src.len() as u32;
        self.node(
            NodeKind::Script {
                body: NodeList::EMPTY,
            },
            0,
            end,
        )
    }

    // ----- tokens -----

    /// Consumes the current token.
    #[inline]
    pub(crate) fn advance(&mut self) {
        self.prev_end = self.tok.end;
        self.tok = self.lx.next_token();
    }

    /// The token after the current one, without consuming anything.
    pub(crate) fn peek(&mut self) -> Token {
        let saved = self.lx.pos;
        let saved_error = self.lx.error.take();
        let tok = self.lx.next_token();
        self.lx.pos = saved;
        self.lx.error = saved_error;
        tok
    }

    /// The two tokens after the current one, without consuming anything.
    pub(crate) fn peek2(&mut self) -> (Token, Token) {
        let saved = self.lx.pos;
        let saved_error = self.lx.error.take();
        let first = self.lx.next_token();
        let second = self.lx.next_token();
        self.lx.pos = saved;
        self.lx.error = saved_error;
        (first, second)
    }

    #[inline]
    pub(crate) fn at(&self, kind: TokenKind) -> bool {
        self.tok.kind == kind
    }

    #[inline]
    pub(crate) fn eat(&mut self, kind: TokenKind) -> bool {
        if self.tok.kind == kind {
            self.advance();
            true
        } else {
            false
        }
    }

    pub(crate) fn expect(&mut self, kind: TokenKind) -> PResult<()> {
        if self.tok.kind == kind {
            self.advance();
            Ok(())
        } else {
            let message = format!(
                "Expected {} but found {}",
                kind.describe(),
                self.tok.kind.describe()
            );
            self.fail(self.tok_span(), message)
        }
    }

    /// Is the current token the unescaped contextual keyword `name`?
    #[inline]
    pub(crate) fn is_contextual(&self, name: Atom) -> bool {
        self.tok.kind == TokenKind::Ident && self.tok.atom == name && !self.tok.escaped()
    }

    pub(crate) fn eat_contextual(&mut self, name: Atom) -> bool {
        if self.is_contextual(name) {
            self.advance();
            true
        } else {
            false
        }
    }

    pub(crate) fn expect_contextual(&mut self, name: Atom) -> PResult<()> {
        if self.eat_contextual(name) {
            Ok(())
        } else {
            let message = format!("Expected '{}'", self.lx.atoms.to_str_lossy(name));
            self.fail(self.tok_span(), message)
        }
    }

    #[inline]
    pub(crate) fn tok_span(&self) -> Span {
        Span::new(self.tok.start, self.tok.end)
    }

    /// May a semicolon be inserted before the current token?
    #[inline]
    pub(crate) fn can_insert_semicolon(&self) -> bool {
        matches!(self.tok.kind, TokenKind::Eof | TokenKind::RBrace) || self.tok.newline_before()
    }

    /// Consumes a statement terminator, applying automatic semicolon insertion.
    pub(crate) fn semicolon(&mut self) -> PResult<()> {
        if self.eat(TokenKind::Semi) || self.can_insert_semicolon() {
            Ok(())
        } else {
            let message = format!("Expected ';' but found {}", self.tok.kind.describe());
            self.fail(self.tok_span(), message)
        }
    }

    // ----- errors -----

    pub(crate) fn fail<T>(&mut self, span: Span, message: impl Into<String>) -> PResult<T> {
        if self.error.is_none() {
            // A lexical error in the current token outranks whatever the
            // parser would say about that token.
            let lexical = match &self.lx.error {
                Some(e) if self.tok.kind == TokenKind::Error && span.start >= self.tok.start => {
                    Some(SyntaxError {
                        span: Span::new(e.start, e.end),
                        message: e.message.to_string(),
                    })
                }
                _ => None,
            };
            self.error = Some(lexical.unwrap_or_else(|| SyntaxError {
                span,
                message: message.into(),
            }));
        }
        Err(Abort)
    }

    pub(crate) fn unexpected<T>(&mut self) -> PResult<T> {
        let message = format!("Unexpected {}", self.tok.kind.describe());
        self.fail(self.tok_span(), message)
    }

    pub(crate) fn fail_at<T>(&mut self, pos: u32, message: impl Into<String>) -> PResult<T> {
        self.fail(
            Span::new(
                pos,
                pos.saturating_add(1).min(self.src.len() as u32).max(pos),
            ),
            message,
        )
    }

    // ----- recursion limit -----

    /// Called on entry to every self-recursive production. Each call must be
    /// paired with [`Parser::leave`] on the success path.
    ///
    /// Two limits apply. The depth counter is the documented, deterministic
    /// one. The stack budget measures what recursion really costs on this
    /// build, whatever the frame sizes are, so that the parser cannot
    /// overflow the stack it was given.
    #[inline]
    pub(crate) fn enter(&mut self) -> PResult<()> {
        self.depth += 1;
        let used = self.stack_base.abs_diff(stack_pointer());
        if self.depth > self.stats.depth {
            self.stats.depth = self.depth;
        }
        if used > self.stats.stack_bytes {
            self.stats.stack_bytes = used;
        }
        if self.depth > self.limits.max_depth {
            return self.fail(self.tok_span(), "Program is nested too deeply");
        }
        if used > self.limits.max_stack_bytes {
            self.stack_exhausted = self.error.is_none();
            return self.fail(self.tok_span(), "Program is nested too deeply");
        }
        Ok(())
    }

    #[inline]
    pub(crate) fn leave(&mut self) {
        self.depth -= 1;
    }

    // ----- tree building -----

    #[inline]
    pub(crate) fn node(&mut self, kind: NodeKind, start: u32, end: u32) -> NodeId {
        let id = NodeId::from_index(self.nodes.len());
        self.nodes.push(Node {
            span: Span::new(start, end),
            kind,
        });
        id
    }

    #[inline]
    pub(crate) fn kind(&self, id: NodeId) -> NodeKind {
        self.nodes[id.index()].kind
    }

    #[inline]
    pub(crate) fn span(&self, id: NodeId) -> Span {
        self.nodes[id.index()].span
    }

    #[inline]
    pub(crate) fn set_kind(&mut self, id: NodeId, kind: NodeKind) {
        self.nodes[id.index()].kind = kind;
    }

    /// Moves the scratch entries above `mark` into permanent list storage.
    pub(crate) fn finish_list(&mut self, mark: usize) -> NodeList {
        let len = self.scratch.len() - mark;
        if len == 0 {
            return NodeList::EMPTY;
        }
        let start = self.lists.len() as u32;
        self.lists.extend_from_slice(&self.scratch[mark..]);
        self.scratch.truncate(mark);
        NodeList {
            start,
            len: len as u32,
        }
    }

    #[inline]
    pub(crate) fn list_len(&self, list: NodeList) -> usize {
        list.len as usize
    }

    #[inline]
    pub(crate) fn list_get(&self, list: NodeList, index: usize) -> NodeId {
        self.lists[list.start as usize + index]
    }

    pub(crate) fn add_function(&mut self, data: FunctionData) -> FuncId {
        let id = FuncId(self.functions.len() as u32);
        self.functions.push(data);
        id
    }

    pub(crate) fn function_name(&self, id: FuncId) -> Option<Atom> {
        self.functions[id.index()].name
    }

    /// Follows `Paren` wrappers down to the expression inside.
    pub(crate) fn strip_parens(&self, mut id: NodeId) -> NodeId {
        while let NodeKind::Paren { expr } = self.kind(id) {
            id = expr;
        }
        id
    }

    pub(crate) fn atom_text(&self, atom: Atom) -> String {
        self.lx.atoms.to_str_lossy(atom).into_owned()
    }

    // ----- identifiers -----

    /// Checks `name` against the words that are reserved in the current
    /// context: `yield`, `await`, `arguments` in class initializers, and the
    /// strict-mode reserved words. Applies to identifier references, binding
    /// identifiers and labels alike.
    pub(crate) fn check_reserved(&mut self, name: Atom, span: Span) -> PResult<()> {
        if name.index() > atoms::ARGUMENTS.index() {
            return Ok(());
        }
        if name == atoms::YIELD {
            if self.in_generator() {
                return self.fail(span, "Cannot use 'yield' as an identifier in a generator");
            }
            if self.strict {
                return self.fail(span, "'yield' is reserved in strict mode");
            }
        } else if name == atoms::AWAIT {
            if self.in_async() {
                return self.fail(
                    span,
                    "Cannot use 'await' as an identifier in an async function",
                );
            }
            if self.in_static_block() {
                return self.fail(
                    span,
                    "Cannot use 'await' in a class static initialization block",
                );
            }
            if self.is_module {
                return self.fail(span, "'await' is reserved in modules");
            }
            if self.await_ident_pos.is_none() {
                self.await_ident_pos = Some(span.start);
            }
        } else if name == atoms::ARGUMENTS {
            if self.in_class_initializer() {
                return self.fail(
                    span,
                    "'arguments' is not allowed in class field initializers or static blocks",
                );
            }
            self.mark_function_use(crate::ast::FunctionFlags::USES_ARGUMENTS);
        } else if self.strict && name.is_strict_reserved() {
            let message = format!("'{}' is reserved in strict mode", self.atom_text(name));
            return self.fail(span, message);
        }
        Ok(())
    }

    /// `check_reserved` plus the strict-mode ban on binding `eval` and
    /// `arguments`.
    pub(crate) fn check_binding_name(&mut self, name: Atom, span: Span) -> PResult<()> {
        self.check_reserved(name, span)?;
        if self.strict && (name == atoms::EVAL || name == atoms::ARGUMENTS) {
            let message = format!("Cannot bind '{}' in strict mode", self.atom_text(name));
            return self.fail(span, message);
        }
        Ok(())
    }

    /// The current token must be an identifier that is valid as a reference
    /// or label here. Returns its name without consuming it.
    pub(crate) fn ident_token(&mut self) -> PResult<Atom> {
        match self.tok.kind {
            TokenKind::Ident => {
                let name = self.tok.atom;
                self.check_reserved(name, self.tok_span())?;
                Ok(name)
            }
            TokenKind::EscapedKeyword => {
                self.fail(self.tok_span(), "Keywords cannot contain escape sequences")
            }
            _ => self.unexpected(),
        }
    }

    /// The current token must be a LabelIdentifier. Like [`Self::ident_token`],
    /// except that `arguments` is always allowed: the ban on it in class
    /// field initializers and static blocks (ContainsArguments, 15.7.1)
    /// concerns identifier references only.
    pub(crate) fn label_token(&mut self) -> PResult<Atom> {
        if self.tok.kind == TokenKind::Ident && self.tok.atom == atoms::ARGUMENTS {
            return Ok(atoms::ARGUMENTS);
        }
        self.ident_token()
    }

    /// Parses a BindingIdentifier and returns its name and span. The caller
    /// declares it.
    pub(crate) fn parse_binding_name(&mut self) -> PResult<(Atom, Span)> {
        let span = self.tok_span();
        let name = match self.tok.kind {
            TokenKind::Ident => self.tok.atom,
            TokenKind::EscapedKeyword => {
                return self.fail(span, "Keywords cannot contain escape sequences");
            }
            _ => return self.unexpected(),
        };
        self.check_binding_name(name, span)?;
        self.advance();
        Ok((name, span))
    }
}
