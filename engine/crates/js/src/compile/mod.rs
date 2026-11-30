//! The compiler: syntax tree in, register bytecode out.
//!
//! Two passes. `scope.rs` builds the scopes and resolves every name. The
//! emitter (this file for functions and bookkeeping, `expr.rs` for
//! expressions, `stmt.rs` for statements) then walks each function once
//! and writes its instructions. The tree is dropped afterwards.
//!
//! Registers: the parameters come first (the caller put the arguments
//! there), then the variables no closure captures, allocated as their scope
//! is entered and released when it is left, then temporaries, also in stack
//! order. A function that would need more than 255 registers at once is
//! compiled to a stub that stops the script; nothing panics.
//!
//! Recursion follows the nesting of the program, which the parser bounds
//! (`MAX_NESTING_DEPTH`); operator, member and call chains, which it does
//! not bound, are compiled in loops. The compiler first runs on the
//! caller's stack with a small budget and moves to a thread with a large
//! stack when the program is too deeply nested for that.

mod expr;
pub(crate) mod scope;
mod stmt;

use crate::ast::{FuncId, FunctionFlags, NodeId, NodeKind, Program};
use crate::atom::{Atom, atoms};
use crate::bytecode::{
    self, BIND_LEXICAL, BIND_MUTABLE, BIND_STRICT, BIND_VAR, CodeFlags, FunctionCode, FunctionHead,
    Handler, LazyCompile, ScopeDesc, Script, ScriptCode, TopDeclarations, op,
};
use crate::{EvalContext, SyntaxError};
use scope::{Analysis, NONE, Res, ScopeKind, Storage, SynthUnit, TopKind, VarKind};
use std::collections::HashMap;
use std::sync::Arc;

/// Why a source text could not be compiled.
#[derive(Clone, Debug)]
pub enum CompileError {
    /// The text is not a valid program (early errors included).
    Syntax(SyntaxError),
    /// The program is beyond an implementation limit.
    Limit(String),
}

impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CompileError::Syntax(error) => write!(f, "{error}"),
            CompileError::Limit(what) => write!(f, "{what}"),
        }
    }
}

impl std::error::Error for CompileError {}

/// Call-stack bytes the compiler may use on the caller's thread.
const INLINE_STACK_BYTES: usize = 192 * 1024;
/// Stack of the thread that compiles deeply nested programs.
const DEEP_STACK_BYTES: usize = 128 * 1024 * 1024;

/// Compiles a script. The result can be run in any agent, any number of
/// times, and shared between threads.
pub fn compile_script(source: &str) -> Result<Script, CompileError> {
    let program = crate::parse_script(source).map_err(first_error)?;
    compile_program_with(&program, source, TopKind::Script, CodeFlags(0), Some(LazyKind::Script))
}

fn first_error(errors: Vec<SyntaxError>) -> CompileError {
    match errors.into_iter().next() {
        Some(error) => CompileError::Syntax(error),
        None => CompileError::Limit("syntax error".to_string()),
    }
}

/// Compiles a module (the Module goal). Run it with [`crate::Cx::load_module`].
pub fn compile_module(source: &str) -> Result<Script, CompileError> {
    let program = crate::parse(source, crate::SourceKind::Module).map_err(first_error)?;
    compile_program_with(&program, source, TopKind::Module, CodeFlags(0), Some(LazyKind::Module))
}

/// Compiles eval code with its lexical/class context and visible private names.
pub(crate) fn compile_eval(
    source: &str,
    context: EvalContext,
    private_names: &[String],
) -> Result<Script, CompileError> {
    let program =
        crate::parse_eval_with_private(source, context, private_names).map_err(first_error)?;
    let mut flags = CodeFlags::EVAL;
    if context.in_function {
        flags |= CodeFlags::IN_FUNCTION;
    }
    if context.in_method {
        flags |= CodeFlags::HAS_HOME_OBJECT;
    }
    if context.in_derived_constructor {
        flags |= CodeFlags::DERIVED_CONSTRUCTOR;
    }
    if context.in_class_field_initializer {
        flags |= CodeFlags::FIELD_INIT;
    }
    compile_program(&program, source, TopKind::Eval, CodeFlags(flags))
}

/// Compiles the text of a dynamic function (`new Function(...)`): a script
/// whose completion value is the function.
pub(crate) fn compile_dynamic_function(
    params: &str,
    body: &str,
    kind: crate::DynamicFunctionKind,
) -> Result<Script, CompileError> {
    let program = crate::parse_function_parts(params, body, kind).map_err(first_error)?;
    let source = crate::dynamic_function_source(params, body, kind);
    compile_program(&program, &source, TopKind::Script, CodeFlags(0))
}

pub(crate) fn compile_program(
    program: &Program,
    source: &str,
    top: TopKind,
    top_flags: CodeFlags,
) -> Result<Script, CompileError> {
    compile_program_with(program, source, top, top_flags, None)
}

/// How the source of a lazily compiled script is parsed again.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum LazyKind {
    Script,
    Module,
}

fn compile_program_with(
    program: &Program,
    source: &str,
    top: TopKind,
    top_flags: CodeFlags,
    lazy: Option<LazyKind>,
) -> Result<Script, CompileError> {
    let code = match compile_with_stack(program, source, top, top_flags, INLINE_STACK_BYTES, lazy) {
        Ok(code) => code,
        Err(Overflow) => {
            // Too deep for the caller's stack: once more with a large one.
            let limit = DEEP_STACK_BYTES - DEEP_STACK_BYTES / 8;
            let result = std::thread::scope(|scope| {
                std::thread::Builder::new()
                    .name("feather-js-compiler".to_string())
                    .stack_size(DEEP_STACK_BYTES)
                    .spawn_scoped(scope, move || {
                        compile_with_stack(program, source, top, top_flags, limit, lazy)
                    })
                    .ok()
                    .and_then(|handle| handle.join().ok())
            });
            match result {
                Some(Ok(code)) => code,
                _ => {
                    return Err(CompileError::Limit(
                        "Program is nested too deeply".to_string(),
                    ));
                }
            }
        }
    };
    Ok(Script(Arc::new(code)))
}

/// The recursion ran out of its stack budget.
struct Overflow;

fn compile_with_stack(
    program: &Program,
    source: &str,
    top: TopKind,
    top_flags: CodeFlags,
    stack_limit: usize,
    lazy: Option<LazyKind>,
) -> Result<ScriptCode, Overflow> {
    let analysis = scope::analyse(program, top, stack_limit).map_err(|()| Overflow)?;
    let units = analysis.funcs.len();
    let mut c = Compiler {
        p: program,
        source,
        a: analysis,
        names: Names::new(program),
        functions: (0..units).map(|_| FunctionCode::default()).collect(),
        compiled: vec![false; units],
        queue: Vec::new(),
        hints: vec![NONE; units],
        spans: declaration_spans(program, units),
        s: FnState::default(),
        stack_base: scope::stack_pointer(),
        stack_limit,
        overflow: false,
        top,
        top_flags,
        module: None,
        out: None,
    };
    c.compile_top();
    while let Some(unit) = c.queue.pop() {
        if !c.compiled[unit as usize] {
            c.compile_function(unit);
        }
        if c.overflow {
            return Err(Overflow);
        }
    }
    if c.overflow {
        return Err(Overflow);
    }
    // Functions nothing refers to (inside constructs that are not
    // implemented yet) stay as stubs.
    for (unit, done) in c.compiled.iter().enumerate() {
        if !done {
            let name = c.names.text("unreachable function");
            c.functions[unit].code = vec![bytecode::abc(op::Unsupported, 0, 0, 0), name];
            c.functions[unit].nregs = 1;
            c.functions[unit].name = NONE;
        }
    }
    // Every body was compiled, so the name table is complete and every
    // head is known; a lazy script keeps only the top-level body and makes
    // the others again when they are needed (`compile_lazily`).
    let lazy = lazy.filter(|_| c.functions.len() > 1 && !eager_requested()).map(|kind| LazyCompile {
        kind,
        state: None,
        idle: 0,
        rebuilds: 0,
        error_name: c.names.text("internal error: a function could not be compiled again"),
    });
    let module = c.module.take();
    Ok(ScriptCode::new(
        source.into(),
        c.functions,
        c.names.bytes,
        c.names.ends,
        module,
        lazy,
    ))
}

/// `FEATHER_JS_EAGER` set in the environment keeps every body compiled
/// up front (for measuring what lazy compilation saves).
fn eager_requested() -> bool {
    static EAGER: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *EAGER.get_or_init(|| std::env::var_os("FEATHER_JS_EAGER").is_some())
}

/// A lazily compiled script parsed and analysed again, from which bodies
/// are compiled one at a time.
pub(crate) struct LazyState {
    program: Program,
    analysis: Option<Analysis>,
    names: Names,
    hints: Vec<u32>,
    spans: Vec<(u32, u32)>,
    top: TopKind,
}

impl LazyState {
    pub(crate) fn heap_bytes(&self) -> usize {
        let analysis = self.analysis.as_ref().map_or(0, |a| {
            a.scopes.capacity() * std::mem::size_of::<scope::ScopeData>()
                + a.vars.capacity() * std::mem::size_of::<scope::VarData>()
                + a.funcs.capacity() * std::mem::size_of::<scope::FuncInfo>()
                + self.program.node_count() * 24
        });
        self.program.heap_bytes()
            + analysis
            + self.names.bytes.capacity()
            + self.names.ends.capacity() * 4
            + self.names.by_text.len() * 48
            + self.names.by_atom.capacity() * 4
            + self.hints.capacity() * 4
            + self.spans.capacity() * 8
    }
}

/// Makes the body of function `unit` of a lazily compiled script: parses
/// and analyses the source again if the state was dropped, compiles the
/// one function, and checks that it came out with the head and the names
/// the first compilation gave it. Anything else (which would be a bug)
/// gives a body that stops the script with an internal error.
pub(crate) fn compile_lazily(code: &ScriptCode, lazy: &mut LazyCompile, unit: u32) -> FunctionCode {
    lazy.idle = 0;
    let made = match lazily_with_stack(code, lazy, unit, INLINE_STACK_BYTES) {
        Ok(made) => made,
        Err(Overflow) => {
            // Too deep for the caller's stack: start again with a large one.
            lazy.state = None;
            let limit = DEEP_STACK_BYTES - DEEP_STACK_BYTES / 8;
            std::thread::scope(|scope| {
                std::thread::Builder::new()
                    .name("feather-js-compiler".to_string())
                    .stack_size(DEEP_STACK_BYTES)
                    .spawn_scoped(scope, || lazily_with_stack(code, lazy, unit, limit).ok().flatten())
                    .ok()
                    .and_then(|handle| handle.join().ok())
                    .flatten()
            })
        }
    };
    let head = code.head(unit).copied().unwrap_or_default();
    match made {
        Some(body) if FunctionHead::of(&body) == head => body,
        _ => {
            lazy.state = None;
            FunctionCode {
                code: vec![bytecode::abc(op::Unsupported, 0, 0, 0), lazy.error_name],
                nregs: head.nparams.max(1),
                nparams: head.nparams,
                length: head.length,
                name: head.name,
                flags: head.flags,
                span: head.span,
                scopes: vec![ScopeDesc::default(); head.nscopes as usize],
                ..FunctionCode::default()
            }
        }
    }
}

fn lazily_with_stack(
    code: &ScriptCode,
    lazy: &mut LazyCompile,
    unit: u32,
    stack_limit: usize,
) -> Result<Option<FunctionCode>, Overflow> {
    if lazy.state.is_none() {
        let (program, top) = match lazy.kind {
            LazyKind::Script => (crate::parse_script(&code.source), TopKind::Script),
            LazyKind::Module => (
                crate::parse(&code.source, crate::SourceKind::Module),
                TopKind::Module,
            ),
        };
        lazy.rebuilds = lazy.rebuilds.saturating_add(1);
        let Ok(program) = program else {
            return Ok(None);
        };
        if program.functions().len() + 1 > code.heads.len() {
            return Ok(None);
        }
        let analysis = scope::analyse(&program, top, stack_limit).map_err(|()| Overflow)?;
        let mut names = Names::new(&program);
        names.bytes = code.name_bytes.clone();
        names.ends = code.name_ends.clone();
        let mut start = 0usize;
        for (id, &end) in code.name_ends.iter().enumerate() {
            if let Some(text) = code.name_bytes.get(start..end as usize) {
                names.by_text.entry(text.into()).or_insert(id as u32);
            }
            start = end as usize;
        }
        lazy.state = Some(Box::new(LazyState {
            hints: code.heads.iter().map(|h| h.name).collect(),
            spans: code.heads.iter().map(|h| h.span).collect(),
            program,
            analysis: Some(analysis),
            names,
            top,
        }));
    }
    let Some(state) = lazy.state.as_deref_mut() else {
        return Ok(None);
    };
    let Some(analysis) = state.analysis.take() else {
        return Ok(None);
    };
    let units = analysis.funcs.len();
    if units != code.heads.len() || unit as usize >= units || unit == 0 {
        state.analysis = Some(analysis);
        return Ok(None);
    }
    let names_before = state.names.ends.len();
    let mut c = Compiler {
        p: &state.program,
        source: &code.source,
        a: analysis,
        names: std::mem::replace(&mut state.names, Names::empty()),
        functions: Vec::new(),
        compiled: vec![false; units],
        queue: Vec::new(),
        hints: std::mem::take(&mut state.hints),
        spans: std::mem::take(&mut state.spans),
        s: FnState::default(),
        stack_base: scope::stack_pointer(),
        stack_limit,
        overflow: false,
        top: state.top,
        top_flags: CodeFlags(0),
        module: None,
        out: None,
    };
    c.compile_function(unit);
    let overflow = c.overflow;
    let out = c.out.take();
    state.analysis = Some(c.a);
    state.names = c.names;
    state.hints = c.hints;
    state.spans = c.spans;
    if overflow {
        return Err(Overflow);
    }
    if state.names.ends.len() != names_before {
        // The body named something the first compilation did not: the
        // agents' interned names would not cover it.
        return Ok(None);
    }
    Ok(out)
}

/// The script's name table under construction.
struct Names {
    bytes: Vec<u8>,
    ends: Vec<u32>,
    by_text: HashMap<Box<[u8]>, u32>,
    /// Atom index -> name index + 1.
    by_atom: Vec<u32>,
}

impl Names {
    fn empty() -> Names {
        Names {
            bytes: Vec::new(),
            ends: Vec::new(),
            by_text: HashMap::new(),
            by_atom: Vec::new(),
        }
    }

    fn new(program: &Program) -> Names {
        Names {
            bytes: Vec::new(),
            ends: Vec::new(),
            by_text: HashMap::new(),
            by_atom: vec![0; program.atoms().len()],
        }
    }

    fn bytes(&mut self, text: &[u8]) -> u32 {
        if let Some(&id) = self.by_text.get(text) {
            return id;
        }
        let id = self.ends.len() as u32;
        self.bytes.extend_from_slice(text);
        self.ends.push(self.bytes.len() as u32);
        self.by_text.insert(text.into(), id);
        id
    }

    fn text(&mut self, text: &str) -> u32 {
        self.bytes(text.as_bytes())
    }
}

/// What a `break`, `continue` or `return` passes on its way out.
enum Ctl {
    /// A loop or `switch`, or a labelled statement.
    Target {
        labels: Vec<Atom>,
        /// `continue` is allowed (a loop).
        is_loop: bool,
        /// An unlabelled `break` stops here (a loop or `switch`).
        is_breakable: bool,
        breaks: Vec<usize>,
        continues: Vec<usize>,
    },
    /// An environment record to pop.
    Env,
    /// A `finally` block that must run first.
    Finally {
        kind_reg: u8,
        value_reg: u8,
        /// Jumps to the entry of the finally block.
        entries: Vec<usize>,
        /// Ways of leaving after the block: the code stored in `kind_reg`
        /// and what to do then.
        exits: Vec<(i16, Exit)>,
    },
    /// An iterator to close when an abrupt exit crosses it.
    Iterator {
        value_reg: u8,
        exits: Vec<(Exit, Vec<usize>)>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Exit {
    Break(usize),
    Continue(usize),
    Return,
}

/// State of the function being compiled.
#[derive(Default)]
struct FnState {
    unit: u32,
    code: Vec<u32>,
    numbers: Vec<f64>,
    number_index: HashMap<u64, u32>,
    handlers: Vec<Handler>,
    scopes: Vec<ScopeDesc>,
    scope_index: HashMap<u32, u32>,
    sites: Vec<u32>,
    templates: Vec<bytecode::TemplateSite>,
    regexps: Vec<(u32, u32)>,
    positions: Vec<(u32, u32)>,
    strict_ranges: Vec<(u32, u32)>,
    next_reg: u32,
    max_reg: u32,
    /// Current scope of the analysis.
    scope: u32,
    strict: bool,
    ctl: Vec<Ctl>,
    /// Pending short-circuit jumps of the optional chains being compiled.
    chains: Vec<Vec<usize>>,
    /// Register of the completion value (scripts and eval code).
    completion: Option<u8>,
    /// Labels waiting for the statement they belong to.
    pending_labels: Vec<Atom>,
    /// The function needs more registers than a frame has.
    failed: Option<&'static str>,
    /// In an async function: the register of its frame record
    /// (`op::AsyncStart`); the one after it is a scratch register of the
    /// returns.
    async_reg: Option<u8>,
    /// The function is an async generator: `async_reg` holds its object.
    async_gen: bool,
    /// The register of the dispose capability of the innermost scope with
    /// `using` declarations.
    dispose: Option<u8>,
    /// An `await` was emitted.
    awaits: bool,
}

pub(crate) struct Compiler<'p> {
    p: &'p Program,
    source: &'p str,
    a: Analysis,
    names: Names,
    functions: Vec<FunctionCode>,
    compiled: Vec<bool>,
    queue: Vec<u32>,
    /// Name inferred for an anonymous function from where it is defined.
    hints: Vec<u32>,
    /// Source range of each function's text, set where it is defined.
    spans: Vec<(u32, u32)>,
    s: FnState,
    stack_base: usize,
    stack_limit: usize,
    overflow: bool,
    top: TopKind,
    top_flags: CodeFlags,
    /// What the module imports and exports, once its top level is compiled.
    module: Option<Box<bytecode::ModuleInfo>>,
    /// The body compiled by `compile_lazily` (which has no `functions`).
    out: Option<FunctionCode>,
}

/// Registers of one frame.
const MAX_REGISTERS: u32 = 255;

impl Compiler<'_> {
    // ----- emission primitives -----

    #[inline]
    fn pc(&self) -> usize {
        self.s.code.len()
    }

    #[inline]
    fn emit(&mut self, ins: u32) {
        self.s.code.push(ins);
    }

    #[inline]
    fn emit_abc(&mut self, opcode: u8, a: u8, b: u8, c: u8) {
        if opcode == op::Await {
            self.s.awaits = true;
        }
        self.s.code.push(bytecode::abc(opcode, a, b, c));
    }

    #[inline]
    fn emit_x(&mut self, opcode: u8, a: u8, b: u8, c: u8, ext: u32) {
        self.s.code.push(bytecode::abc(opcode, a, b, c));
        self.s.code.push(ext);
    }

    /// An instruction that names a property: its extension word is a site.
    fn emit_site(&mut self, opcode: u8, a: u8, b: u8, name: u32) {
        let site = self.s.sites.len() as u32;
        self.s.sites.push(name);
        self.emit_x(opcode, a, b, 0, site);
    }

    /// A forward jump to be patched; returns its position.
    fn jump(&mut self) -> usize {
        let at = self.pc();
        self.emit(bytecode::sax(op::Jump, 0));
        at
    }

    /// A conditional forward jump on register `a`, to be patched.
    fn jump_if(&mut self, opcode: u8, a: u8) -> usize {
        let at = self.pc();
        self.emit_x(opcode, a, 0, 0, 0);
        at
    }

    /// Makes the jump at `at` land here.
    fn patch(&mut self, at: usize) {
        let here = self.pc();
        self.patch_to(at, here);
    }

    fn patch_to(&mut self, at: usize, target: usize) {
        let opcode = bytecode::ins_op(self.s.code[at]);
        if opcode == op::Jump {
            let offset = target as i64 - (at as i64 + 1);
            if offset > i64::from(bytecode::SAX_MAX) || offset < i64::from(bytecode::SAX_MIN) {
                self.s.failed = Some("function too large");
                return;
            }
            self.s.code[at] = bytecode::sax(op::Jump, offset as i32);
        } else {
            let offset = target as i64 - (at as i64 + 2);
            if offset > i64::from(i32::MAX) || offset < i64::from(i32::MIN) {
                self.s.failed = Some("function too large");
                return;
            }
            self.s.code[at + 1] = offset as i32 as u32;
        }
    }

    fn patch_all(&mut self, jumps: Vec<usize>) {
        for at in jumps {
            self.patch(at);
        }
    }

    /// A backward jump to `target`, where the budget is checked.
    fn emit_loop(&mut self, target: usize) {
        let offset = target as i64 - (self.pc() as i64 + 1);
        if offset < i64::from(bytecode::SAX_MIN) {
            self.s.failed = Some("function too large");
            return;
        }
        self.emit(bytecode::sax(op::Loop, offset as i32));
    }

    // ----- registers -----

    /// A fresh temporary register.
    fn tmp(&mut self) -> u8 {
        let r = self.s.next_reg;
        if r >= MAX_REGISTERS {
            self.s.failed = Some("function needs too many registers");
            return (MAX_REGISTERS - 1) as u8;
        }
        self.s.next_reg = r + 1;
        if self.s.next_reg > self.s.max_reg {
            self.s.max_reg = self.s.next_reg;
        }
        r as u8
    }

    /// `n` consecutive fresh registers; returns the first.
    fn tmps(&mut self, n: u32) -> u8 {
        let first = self.s.next_reg;
        if first + n > MAX_REGISTERS {
            self.s.failed = Some("function needs too many registers");
            return 0;
        }
        self.s.next_reg = first + n;
        if self.s.next_reg > self.s.max_reg {
            self.s.max_reg = self.s.next_reg;
        }
        first as u8
    }

    #[inline]
    fn mark(&self) -> u32 {
        self.s.next_reg
    }

    #[inline]
    fn release(&mut self, mark: u32) {
        self.s.next_reg = mark;
    }

    // ----- constants and names -----

    fn name(&mut self, atom: Atom) -> u32 {
        let index = atom.index() as usize;
        if let Some(&known) = self.names.by_atom.get(index)
            && known != 0
        {
            return known - 1;
        }
        let id = self.names.bytes(self.p.atoms().bytes(atom));
        if let Some(slot) = self.names.by_atom.get_mut(index) {
            *slot = id + 1;
        }
        id
    }

    fn load_number(&mut self, dst: u8, n: f64) {
        let i = n as i16;
        if f64::from(i) == n && (i != 0 || n.is_sign_positive()) {
            self.emit(bytecode::asbx(op::LoadInt, dst, i));
            return;
        }
        let bits = if n.is_nan() {
            f64::NAN.to_bits()
        } else {
            n.to_bits()
        };
        let index = match self.s.number_index.get(&bits) {
            Some(&index) => index,
            None => {
                let index = self.s.numbers.len() as u32;
                self.s.numbers.push(n);
                self.s.number_index.insert(bits, index);
                index
            }
        };
        if index > u32::from(u16::MAX) {
            self.s.failed = Some("function has too many numeric constants");
            return;
        }
        self.emit(bytecode::abx(op::LoadNum, dst, index as u16));
    }

    fn load_string(&mut self, dst: u8, atom: Atom) {
        let name = self.name(atom);
        self.emit_x(op::LoadStr, dst, 0, 0, name);
    }

    fn position(&mut self, node: NodeId) {
        let pc = self.pc() as u32;
        let offset = self.p.span(node).start;
        match self.s.positions.last() {
            Some(&(last_pc, _)) if last_pc == pc => {}
            _ => self.s.positions.push((pc, offset)),
        }
    }

    /// Stops the script when executed: `feature` is not implemented.
    fn unsupported(&mut self, feature: &str) {
        let name = self.names.text(feature);
        self.emit_x(op::Unsupported, 0, 0, 0, name);
    }

    fn enter(&mut self) -> bool {
        if self.overflow {
            return false;
        }
        if self.stack_base.abs_diff(scope::stack_pointer()) > self.stack_limit {
            self.overflow = true;
            return false;
        }
        true
    }

    // ----- scopes -----

    fn scope_desc(&mut self, scope: u32) -> u32 {
        if let Some(&index) = self.s.scope_index.get(&scope) {
            return index;
        }
        let data = &self.a.scopes[scope as usize];
        let kind = data.kind;
        let unit = &self.a.funcs[data.func as usize];
        let is_var_scope = match kind {
            ScopeKind::Function | ScopeKind::FunctionBody => true,
            ScopeKind::EvalTop => data.strict,
            _ => false,
        };
        let is_param_scope = kind == ScopeKind::Function && unit.body_scope != NONE;
        let is_private_scope = kind == ScopeKind::ClassPrivate;
        let mut bindings = vec![(0u32, 0u8); data.env_slots as usize];
        let vars = data.vars.clone();
        for id in vars {
            let var = &self.a.vars[id as usize];
            let Storage::Env(slot) = var.storage else {
                continue;
            };
            let bits = if is_private_scope {
                var.priv_kind
            } else {
                let bits = match var.kind {
                    VarKind::Var
                    | VarKind::Param
                    | VarKind::Function
                    | VarKind::Arguments
                    | VarKind::Catch => BIND_MUTABLE | BIND_VAR,
                    VarKind::Let => BIND_MUTABLE | BIND_LEXICAL,
                    VarKind::Const => BIND_LEXICAL | BIND_STRICT,
                    VarKind::BlockFunction => BIND_MUTABLE,
                    VarKind::FuncName => BIND_VAR,
                    VarKind::Import => BIND_STRICT,
                    VarKind::This | VarKind::NewTarget | VarKind::Callee | VarKind::Private => 0,
                };
                // Parameters of a list with defaults or patterns start dead.
                if var.kind == VarKind::Param && var.has_tdz {
                    bits | BIND_LEXICAL
                } else {
                    bits
                }
            };
            let atom = var.name;
            let name = self.name(atom);
            if let Some(entry) = bindings.get_mut(slot as usize) {
                *entry = (name, bits);
            }
        }
        let index = self.s.scopes.len() as u32;
        self.s.scopes.push(ScopeDesc {
            bindings,
            is_var_scope,
            is_param_scope,
            is_private_scope,
        });
        self.s.scope_index.insert(scope, index);
        index
    }

    fn emit_push_env(&mut self, scope: u32) {
        let index = self.scope_desc(scope);
        if index > u32::from(u16::MAX) {
            self.s.failed = Some("function has too many scopes");
            return;
        }
        self.emit(bytecode::abx(op::PushEnv, 0, index as u16));
    }

    fn emit_push_private_env(&mut self, scope: u32) {
        let index = self.scope_desc(scope);
        if index > u32::from(u16::MAX) {
            self.s.failed = Some("function has too many scopes");
            return;
        }
        self.emit(bytecode::abx(op::PushPrivateEnv, 0, index as u16));
    }

    /// Gives every register variable of `scope` its register.
    fn allocate_registers(&mut self, scope: u32) {
        let vars = self.a.scopes[scope as usize].vars.clone();
        for id in vars {
            let var = &self.a.vars[id as usize];
            if var.storage != Storage::Register || var.reg != NONE {
                continue;
            }
            let (kind, tdz) = (var.kind, var.tdz);
            let reg = self.tmp();
            self.a.vars[id as usize].reg = u32::from(reg);
            if tdz {
                self.emit_abc(op::LoadUninit, reg, 0, 0);
            } else if matches!(kind, VarKind::Let | VarKind::Const) {
                // No reference can see it before its declaration runs.
            }
        }
    }

    /// Enters a block-like scope: environment record, registers.
    fn enter_scope(&mut self, scope: u32) {
        self.s.scope = scope;
        if self.a.scopes[scope as usize].has_env {
            self.emit_push_env(scope);
            self.s.ctl.push(Ctl::Env);
        }
        self.allocate_registers(scope);
    }

    /// Leaves the scope entered with the register mark `mark`.
    fn exit_scope(&mut self, scope: u32, mark: u32) {
        if self.a.scopes[scope as usize].has_env {
            self.emit_abc(op::PopEnv, 0, 0, 0);
            self.s.ctl.pop();
        }
        self.s.scope = self.a.scopes[scope as usize].parent;
        self.release(mark);
    }

    // ----- variables -----

    fn env_operands(&mut self, opcode: u8, wide: u8, reg: u8, hops: u32, slot: u32) {
        if hops < 256 && slot < 256 {
            self.emit_abc(opcode, reg, hops as u8, slot as u8);
        } else if hops < (1 << 12) && slot < (1 << 20) {
            self.emit_x(wide, reg, 0, 0, hops << 20 | slot);
        } else {
            self.s.failed = Some("scope chain too long");
        }
    }

    /// Reads variable `id` into some register and returns it. A register
    /// variable is returned in place: the caller must not write to it.
    fn var_read(&mut self, id: u32, check: bool) -> u8 {
        let var = &self.a.vars[id as usize];
        let (storage, reg, atom, scope) = (var.storage, var.reg, var.name, var.scope);
        match storage {
            Storage::Register => {
                if reg == NONE {
                    self.s.failed = Some("internal: variable without a register");
                    return 0;
                }
                if check {
                    let name = self.name(atom);
                    self.emit_x(op::CheckTdz, reg as u8, 0, 0, name);
                }
                reg as u8
            }
            Storage::Env(slot) => {
                let t = self.tmp();
                let hops = self.a.hops(self.s.scope, scope);
                self.env_operands(op::GetEnv, op::GetEnvX, t, hops, slot);
                if check {
                    let name = self.name(atom);
                    self.emit_x(op::CheckTdz, t, 0, 0, name);
                }
                if self.a.vars[id as usize].kind == VarKind::Import {
                    let name = self.name(atom);
                    self.emit_x(op::ImportDeref, t, 0, 0, name);
                }
                t
            }
        }
    }

    /// Reads variable `id` into `dst`.
    fn var_read_to(&mut self, id: u32, check: bool, dst: u8) {
        let var = &self.a.vars[id as usize];
        let (storage, atom, scope) = (var.storage, var.name, var.scope);
        match storage {
            Storage::Register => {
                let reg = self.var_read(id, check);
                if reg != dst {
                    self.emit_abc(op::Move, dst, reg, 0);
                }
            }
            Storage::Env(slot) => {
                let hops = self.a.hops(self.s.scope, scope);
                self.env_operands(op::GetEnv, op::GetEnvX, dst, hops, slot);
                if check {
                    let name = self.name(atom);
                    self.emit_x(op::CheckTdz, dst, 0, 0, name);
                }
                if self.a.vars[id as usize].kind == VarKind::Import {
                    let name = self.name(atom);
                    self.emit_x(op::ImportDeref, dst, 0, 0, name);
                }
            }
        }
    }

    /// Stores `src` into variable `id` without any check: initialisation,
    /// or a plain write the caller has vetted.
    fn var_write(&mut self, id: u32, src: u8) {
        let var = &self.a.vars[id as usize];
        let (storage, reg, scope) = (var.storage, var.reg, var.scope);
        match storage {
            Storage::Register => {
                if reg == NONE {
                    self.s.failed = Some("internal: variable without a register");
                    return;
                }
                if reg as u8 != src {
                    self.emit_abc(op::Move, reg as u8, src, 0);
                }
            }
            Storage::Env(slot) => {
                let hops = self.a.hops(self.s.scope, scope);
                self.env_operands(op::SetEnv, op::SetEnvX, src, hops, slot);
            }
        }
    }

    /// The checks an assignment (not an initialisation) to variable `id`
    /// needs. Returns false when the store must not happen (the variable is
    /// immutable; a TypeError has been emitted where the language wants one).
    fn var_assign_checks(&mut self, id: u32, check: bool) -> bool {
        let var = &self.a.vars[id as usize];
        let (kind, atom) = (var.kind, var.name);
        if check {
            // Assigning to a dead binding is a ReferenceError.
            let mark = self.mark();
            self.var_read(id, true);
            self.release(mark);
        }
        match kind {
            VarKind::Const | VarKind::Import => {
                let name = self.name(atom);
                self.emit_x(op::ThrowConst, 0, 0, 0, name);
                false
            }
            VarKind::FuncName => {
                if self.s.strict {
                    let name = self.name(atom);
                    self.emit_x(op::ThrowConst, 0, 0, 0, name);
                }
                false
            }
            _ => true,
        }
    }

    // ----- functions -----

    fn finish_function(&mut self, unit: u32, mut code: FunctionCode) {
        let state = std::mem::take(&mut self.s);
        if let Some(why) = state.failed {
            let name = self.names.text(why);
            code.code = vec![bytecode::abc(op::Unsupported, 0, 0, 0), name];
            code.handlers = Vec::new();
            code.nregs = code.nparams.max(1);
            code.numbers = Vec::new();
            code.scopes = Vec::new();
            code.sites = Vec::new();
            code.templates = Vec::new();
            code.regexps = Vec::new();
            code.positions = Vec::new();
            code.strict_ranges = Vec::new();
        } else {
            code.code = state.code;
            code.numbers = state.numbers;
            code.handlers = state.handlers;
            code.scopes = state.scopes;
            code.sites = state.sites;
            code.templates = state.templates;
            code.regexps = state.regexps;
            code.positions = bytecode::encode_positions(&state.positions);
            if !state.strict_ranges.is_empty() {
                code.flags.0 |= CodeFlags::HAS_STRICT_RANGES;
            }
            code.strict_ranges = state.strict_ranges;
            code.nregs = state.max_reg.max(1);
        }
        match self.functions.get_mut(unit as usize) {
            Some(slot) => *slot = code,
            None => self.out = Some(code),
        }
        if let Some(done) = self.compiled.get_mut(unit as usize) {
            *done = true;
        }
    }

    fn top_declarations(&mut self) -> TopDeclarations {
        let decls = self.a.funcs[0].decls.clone();
        let mut out = TopDeclarations::default();
        for atom in decls.vars {
            let name = self.name(atom);
            out.vars.push(name);
        }
        for (index, (atom, func)) in decls.functions.iter().enumerate() {
            // Of several declarations of one name the last counts.
            if decls.functions[index + 1..].iter().any(|(a, _)| a == atom) {
                continue;
            }
            let name = self.name(*atom);
            out.functions.push((name, Analysis::unit(*func)));
        }
        for (atom, is_const) in decls.lexical {
            let name = self.name(atom);
            out.lexical.push((name, is_const));
        }
        for atom in decls.annex_functions {
            let name = self.name(atom);
            out.annex_functions.push(name);
        }
        out
    }

    /// Compiles the top-level code of a module: an async function body
    /// (for top-level `await`) whose environment the machine makes. Its
    /// first part, up to `op::ModuleInit`, makes the functions; the rest
    /// runs when the module is evaluated.
    fn compile_module_top(&mut self) {
        let scope = self.a.funcs[0].scope;
        self.s = FnState {
            unit: 0,
            scope,
            strict: true,
            ..FnState::default()
        };
        let record = self.tmp();
        let caught = self.tmp();
        self.s.async_reg = Some(record);
        self.emit_abc(op::AsyncStart, record, 0, 0);
        let start = self.pc();
        let env_scope = self.scope_desc(scope);
        self.allocate_registers(scope);
        self.capture_this(0);
        let body = self.p.body().to_vec();
        self.declare_functions(body.clone());
        self.emit_abc(op::ModuleInit, record, 0, 0);
        self.s.awaits = false;
        self.stmts_with_disposal(body);
        self.emit_return(None);
        let end = self.pc();
        self.emit_abc(op::AsyncReturn, caught, record, 1);
        self.s.handlers.push(Handler {
            start: start as u32,
            end: end as u32,
            target: end as u32,
            reg: caught,
        });
        let mut info = self.module_entries(scope);
        info.has_tla = self.s.awaits;
        info.env_scope = env_scope;
        self.module = Some(Box::new(info));
        let code = FunctionCode {
            name: NONE,
            flags: CodeFlags(CodeFlags::STRICT | CodeFlags::ASYNC | CodeFlags::MODULE),
            span: (0, self.p.span(self.p.root).end),
            ..FunctionCode::default()
        };
        self.finish_function(0, code);
    }

    /// The import and export entries of the module (16.2.1.6.1
    /// ParseModule steps 4 to 10).
    fn module_entries(&mut self, scope: u32) -> bytecode::ModuleInfo {
        use bytecode::NONE_NAME;
        let mut info = bytecode::ModuleInfo::default();
        let slot_of = |c: &Self, atom: Atom| -> u32 {
            match c.find_var(scope, atom).map(|v| c.a.vars[v as usize].storage) {
                Some(Storage::Env(slot)) => slot,
                _ => NONE_NAME,
            }
        };
        let body = self.p.body().to_vec();
        // Local names bound by imports: name -> (request, import name).
        let mut imported: Vec<(Atom, u32, u32)> = Vec::new();
        let mut local_exports: Vec<(u32, Atom)> = Vec::new();
        for &stmt in &body {
            match self.p.kind(stmt) {
                NodeKind::ImportDecl {
                    specifiers,
                    request,
                } => {
                    let r = self.module_request(&mut info, request);
                    for &spec in self.p.list(specifiers) {
                        let (local, name) = match self.p.kind(spec) {
                            NodeKind::ImportDefault { local } => (local, self.name(atoms::DEFAULT)),
                            NodeKind::ImportNamespace { local } => (local, NONE_NAME),
                            NodeKind::ImportNamed { imported, local } => {
                                (local, self.name(imported))
                            }
                            _ => continue,
                        };
                        let slot = slot_of(self, local);
                        info.imports.push((r, name, slot));
                        imported.push((local, r, name));
                    }
                }
                NodeKind::ExportNamed {
                    specifiers,
                    request,
                } => {
                    let r = request.map(|request| self.module_request(&mut info, request));
                    for &spec in self.p.list(specifiers) {
                        let NodeKind::ExportSpecifier { local, exported } = self.p.kind(spec)
                        else {
                            continue;
                        };
                        let exported = self.name(exported);
                        match r {
                            Some(r) => {
                                let local = self.name(local);
                                info.indirect_exports.push((exported, r, local));
                            }
                            None => local_exports.push((exported, local)),
                        }
                    }
                }
                NodeKind::ExportAll { exported, request } => {
                    let r = self.module_request(&mut info, request);
                    match exported {
                        Some(name) => {
                            let name = self.name(name);
                            info.indirect_exports.push((name, r, NONE_NAME));
                        }
                        None => info.star_exports.push(r),
                    }
                }
                NodeKind::ExportDecl { declaration } => {
                    let mut names = Vec::new();
                    self.declared_names(declaration, &mut names);
                    for atom in names {
                        let name = self.name(atom);
                        local_exports.push((name, atom));
                    }
                }
                NodeKind::ExportDefault { declaration } => {
                    let local = match self.p.kind(declaration) {
                        NodeKind::FunctionDecl(id) => {
                            self.p.function(id).name.unwrap_or(atoms::STAR_DEFAULT)
                        }
                        NodeKind::ClassDecl { name: Some(name), .. } => match self.p.kind(name) {
                            NodeKind::BindingIdent(atom) => atom,
                            _ => atoms::STAR_DEFAULT,
                        },
                        _ => atoms::STAR_DEFAULT,
                    };
                    let name = self.name(atoms::DEFAULT);
                    local_exports.push((name, local));
                }
                _ => {}
            }
        }
        for (exported, local) in local_exports {
            match imported.iter().find(|(atom, ..)| *atom == local) {
                // A re-export of an imported binding (ParseModule 10.b.ii);
                // of an imported namespace, the same as `export * as`.
                Some(&(_, r, name)) => {
                    info.indirect_exports.push((exported, r, name));
                }
                _ => {
                    let slot = slot_of(self, local);
                    info.local_exports.push((exported, slot));
                }
            }
        }
        info
    }

    /// The index of a module request in `info.requests`, added if new.
    fn module_request(&mut self, info: &mut bytecode::ModuleInfo, request: NodeId) -> u32 {
        let NodeKind::ModuleRequest { source, attributes } = self.p.kind(request) else {
            return 0;
        };
        let specifier = self.name(source);
        let mut kind = bytecode::NONE_NAME;
        for &attribute in self.p.list(attributes) {
            if let NodeKind::ImportAttribute { key, value } = self.p.kind(attribute)
                && self.p.text(key) == "type"
            {
                kind = self.name(value);
            }
        }
        let entry = (specifier, kind);
        match info.requests.iter().position(|&r| r == entry) {
            Some(index) => index as u32,
            None => {
                info.requests.push(entry);
                (info.requests.len() - 1) as u32
            }
        }
    }

    /// The names a declaration binds (BoundNames).
    fn declared_names(&self, node: NodeId, out: &mut Vec<Atom>) {
        match self.p.kind(node) {
            NodeKind::VarDecl { declarations, .. } => {
                for &declarator in self.p.list(declarations) {
                    if let NodeKind::Declarator { target, .. } = self.p.kind(declarator) {
                        self.pattern_names(target, out);
                    }
                }
            }
            NodeKind::FunctionDecl(id) => {
                if let Some(name) = self.p.function(id).name {
                    out.push(name);
                }
            }
            NodeKind::ClassDecl { name: Some(name), .. } => self.pattern_names(name, out),
            _ => {}
        }
    }

    /// The names a binding pattern binds, iteratively.
    fn pattern_names(&self, node: NodeId, out: &mut Vec<Atom>) {
        let mut work = vec![node];
        while let Some(node) = work.pop() {
            match self.p.kind(node) {
                NodeKind::BindingIdent(atom) => out.push(atom),
                NodeKind::ArrayPattern { elements } => {
                    work.extend(self.p.list(elements).iter().rev());
                }
                NodeKind::ObjectPattern { properties } => {
                    work.extend(self.p.list(properties).iter().rev());
                }
                NodeKind::WithDefault { target, .. } => work.push(target),
                NodeKind::Rest { argument } => work.push(argument),
                NodeKind::Property { value, .. } => work.push(value),
                _ => {}
            }
        }
    }

    /// Compiles the top-level code of the script or eval.
    fn compile_top(&mut self) {
        if self.top == TopKind::Module {
            self.compile_module_top();
            return;
        }
        let scope = self.a.funcs[0].scope;
        self.s = FnState {
            unit: 0,
            scope,
            strict: self.p.strict,
            ..FnState::default()
        };
        let completion = self.tmp();
        self.s.completion = Some(completion);
        self.emit_abc(op::LoadUndef, completion, 0, 0);

        let is_eval = self.top == TopKind::Eval;
        let has_env = self.a.scopes[scope as usize].has_env;
        if has_env {
            self.emit_push_env(scope);
        }
        self.allocate_registers(scope);
        self.capture_this(0);
        let decls = self.top_declarations();
        // Function declarations are instantiated first, then the `var`s
        // (16.1.7 steps 16 and 17; 19.2.1.3 steps 17 and 18). The checks
        // that precede them are done by the machine before this code runs.
        if is_eval && self.p.strict {
            self.init_vars_undefined(scope);
            self.declare_functions(self.p.body().to_vec());
        } else {
            for &(name, unit) in &decls.functions {
                let t = self.tmp();
                self.queue.push(unit);
                self.emit_closure(t, unit);
                self.emit_x(op::DeclareVar, t, 1, 0, name);
                self.release(u32::from(t));
            }
            for &name in &decls.annex_functions {
                self.emit_x(op::DeclareVar, 0, 2, 0, name);
            }
            for &name in &decls.vars {
                self.emit_x(op::DeclareVar, 0, 0, 0, name);
            }
        }
        for &stmt in self.p.body() {
            self.stmt(stmt);
        }
        self.emit_abc(op::Return, completion, 0, 0);

        let mut flags = self.top_flags.0;
        flags |= if is_eval {
            CodeFlags::EVAL
        } else {
            CodeFlags::SCRIPT
        };
        if self.p.strict {
            flags |= CodeFlags::STRICT;
        }
        let code = FunctionCode {
            name: NONE,
            flags: CodeFlags(flags),
            span: (0, self.p.span(self.p.root).end),
            decls: Some(Box::new(decls)),
            ..FunctionCode::default()
        };
        self.finish_function(0, code);
    }

    /// Stores `this`, `new.target` and `callee` where arrow functions and
    /// direct `eval` inside the unit find them.
    fn capture_this(&mut self, unit: u32) {
        let info = &self.a.funcs[unit as usize];
        let (this_var, new_target_var, callee_var, is_derived) = (
            info.this_var,
            info.new_target_var,
            info.callee_var,
            info.flags.contains(FunctionFlags::DERIVED_CONSTRUCTOR),
        );
        if this_var != NONE {
            if unit != 0 && is_derived {
                self.emit_abc(op::BindDerivedThisEnv, 0, 0, 0);
            } else if unit == 0 && self.top_flags.has(CodeFlags::DERIVED_CONSTRUCTOR) {
                let t = self.tmp();
                self.emit_abc(op::LoadThis, t, 1, 0);
                self.var_write(this_var, t);
                self.release(u32::from(t));
            } else {
                let t = self.tmp();
                self.emit_abc(op::LoadThis, t, 0, 0);
                self.var_write(this_var, t);
                self.release(u32::from(t));
            }
        }
        if new_target_var != NONE {
            let t = self.tmp();
            self.emit_abc(op::LoadNewTarget, t, 0, 0);
            self.var_write(new_target_var, t);
            self.release(u32::from(t));
        }
        if callee_var != NONE {
            let t = self.tmp();
            self.emit_abc(op::LoadCallee, t, 0, 0);
            self.var_write(callee_var, t);
            self.release(u32::from(t));
        }
    }

    fn emit_closure(&mut self, dst: u8, unit: u32) {
        if unit <= u32::from(u16::MAX) {
            self.emit(bytecode::abx(op::NewClosure, dst, unit as u16));
        } else {
            self.emit_x(op::NewClosureX, dst, 0, 0, unit);
        }
    }

    /// The function declarations among `stmts` (also behind labels), in
    /// order.
    fn function_declarations(&self, stmts: &[NodeId]) -> Vec<(NodeId, FuncId)> {
        let mut found = Vec::new();
        for &stmt in stmts {
            let mut node = stmt;
            loop {
                match self.p.kind(node) {
                    NodeKind::Labeled { body, .. } => node = body,
                    NodeKind::ExportDecl { declaration }
                    | NodeKind::ExportDefault { declaration } => node = declaration,
                    _ => break,
                }
            }
            if let NodeKind::FunctionDecl(id) = self.p.kind(node) {
                found.push((node, id));
            }
        }
        found
    }

    /// Creates the closures of the function declarations among `stmts` and
    /// binds them in the current scope.
    fn declare_functions(&mut self, stmts: Vec<NodeId>) {
        for (_, id) in self.function_declarations(&stmts) {
            let unit = Analysis::unit(id);
            self.queue.push(unit);
            let name = self.p.function(id).name.unwrap_or(atoms::STAR_DEFAULT);
            let Some(var) = self.find_var(self.s.scope, name) else {
                continue;
            };
            let t = self.tmp();
            self.emit_closure(t, unit);
            self.var_write(var, t);
            self.release(u32::from(t));
        }
    }

    fn find_var(&self, scope: u32, name: Atom) -> Option<u32> {
        self.a.scopes[scope as usize]
            .vars
            .iter()
            .copied()
            .find(|&v| self.a.vars[v as usize].name == name)
    }

    /// `var` variables in registers start as undefined (environment slots
    /// are created that way).
    fn init_vars_undefined(&mut self, scope: u32) {
        let vars = self.a.scopes[scope as usize].vars.clone();
        for id in vars {
            let var = &self.a.vars[id as usize];
            if var.storage == Storage::Register
                && matches!(var.kind, VarKind::Var | VarKind::Function)
                && var.reg != NONE
            {
                let reg = var.reg as u8;
                self.emit_abc(op::LoadUndef, reg, 0, 0);
            }
        }
    }

    fn compile_function(&mut self, unit: u32) {
        if let Some(synth) = self.a.funcs[unit as usize].synth {
            self.compile_synthetic(unit, synth);
            return;
        }
        let id = FuncId(unit - 1);
        let data = *self.p.function(id);
        let info = self.a.funcs[unit as usize].clone();
        let flags = data.flags;
        let strict = flags.contains(FunctionFlags::STRICT);
        let params: Vec<NodeId> = self.p.list(data.params).to_vec();
        let simple = flags.contains(FunctionFlags::SIMPLE_PARAMS);

        self.s = FnState {
            unit,
            scope: info.outer_scope,
            strict,
            ..FnState::default()
        };

        let mut code_flags = 0;
        if strict {
            code_flags |= CodeFlags::STRICT;
        }
        let is_arrow = flags.contains(FunctionFlags::ARROW);
        let is_method = flags.contains(FunctionFlags::METHOD);
        let is_accessor =
            flags.contains(FunctionFlags::GETTER) || flags.contains(FunctionFlags::SETTER);
        let is_generator = flags.contains(FunctionFlags::GENERATOR);
        let is_async = flags.contains(FunctionFlags::ASYNC);
        let is_class_ctor = flags.contains(FunctionFlags::CLASS_CONSTRUCTOR);
        let is_derived_ctor = flags.contains(FunctionFlags::DERIVED_CONSTRUCTOR);

        // `new.target`, `super.prop`, `super()` and `arguments` rules inherit
        // from the nearest enclosing non-arrow function (or eval top-level).
        let mut owner = unit;
        while owner != 0
            && self.a.funcs[owner as usize]
                .flags
                .contains(FunctionFlags::ARROW)
        {
            owner = self.a.funcs[owner as usize].parent;
        }
        if owner != 0 {
            code_flags |= CodeFlags::IN_FUNCTION;
            let owner_info = &self.a.funcs[owner as usize];
            let of = owner_info.flags;
            if of.contains(FunctionFlags::METHOD)
                || of.contains(FunctionFlags::GETTER)
                || of.contains(FunctionFlags::SETTER)
                || of.contains(FunctionFlags::CLASS_CONSTRUCTOR)
                || owner_info.is_field_init
            {
                code_flags |= CodeFlags::HAS_HOME_OBJECT;
            }
            if of.contains(FunctionFlags::DERIVED_CONSTRUCTOR) {
                code_flags |= CodeFlags::DERIVED_CONSTRUCTOR;
            }
            if owner_info.is_field_init {
                code_flags |= CodeFlags::FIELD_INIT;
            }
        } else {
            if self.top_flags.has(CodeFlags::IN_FUNCTION) {
                code_flags |= CodeFlags::IN_FUNCTION;
            }
            if self.top_flags.has(CodeFlags::HAS_HOME_OBJECT) {
                code_flags |= CodeFlags::HAS_HOME_OBJECT;
            }
            if self.top_flags.has(CodeFlags::DERIVED_CONSTRUCTOR) {
                code_flags |= CodeFlags::DERIVED_CONSTRUCTOR;
            }
            if self.top_flags.has(CodeFlags::FIELD_INIT) {
                code_flags |= CodeFlags::FIELD_INIT;
            }
        }
        if is_arrow {
            code_flags |= CodeFlags::ARROW;
        }
        if is_method {
            code_flags |= CodeFlags::METHOD;
        }
        if is_accessor {
            code_flags |= CodeFlags::ACCESSOR;
        }
        if is_generator {
            code_flags |= CodeFlags::GENERATOR;
        }
        if is_async {
            code_flags |= CodeFlags::ASYNC;
        }
        if is_class_ctor {
            code_flags |= CodeFlags::CLASS_CONSTRUCTOR;
        }
        if is_derived_ctor {
            code_flags |= CodeFlags::DERIVED_CONSTRUCTOR;
        }
        if is_class_ctor || !(is_arrow || is_method || is_accessor || is_generator || is_async) {
            code_flags |= CodeFlags::CONSTRUCTOR;
        }

        // `length`: parameters before the first default or rest.
        let mut length = 0;
        for &param in &params {
            if matches!(
                self.p.kind(param),
                NodeKind::WithDefault { .. } | NodeKind::Rest { .. }
            ) {
                break;
            }
            length += 1;
        }
        let has_rest = params
            .last()
            .is_some_and(|&p| matches!(self.p.kind(p), NodeKind::Rest { .. }));
        // The rest parameter takes no argument register of its own.
        let nparams = params.len() as u32;
        let name = match data.name {
            Some(atom) => self.name(atom),
            None => self.hints[unit as usize],
        };
        let mut code = FunctionCode {
            nparams,
            length,
            name,
            span: match self.spans[unit as usize] {
                (0, 0) => (self.p.span(data.body).start, self.p.span(data.body).end),
                span => span,
            },
            ..FunctionCode::default()
        };

        let unsupported = if nparams > 96 {
            Some("functions with more than 96 parameters")
        } else {
            None
        };
        if let Some(feature) = unsupported {
            self.unsupported(feature);
            self.s.max_reg = nparams.max(1);
            code.flags = CodeFlags(code_flags);
            self.finish_function(unit, code);
            return;
        }

        // The arguments arrive in registers 0..nparams.
        self.s.next_reg = nparams;
        self.s.max_reg = nparams;

        // An async function makes its promise before anything else, and
        // every exception from here on rejects it (27.7.5.1, 10.2.1.4).
        let mut async_body = if is_async {
            let record = self.tmp();
            let caught = self.tmp();
            self.s.async_reg = Some(record);
            if is_generator {
                // An async generator's object is made at `GeneratorStart`,
                // after the parameters, whose errors are thrown to the
                // caller (27.6.3.1 step 1); its body is covered from there.
                self.s.async_gen = true;
            } else {
                self.emit_abc(op::AsyncStart, record, 0, 0);
            }
            Some((self.pc(), record, caught))
        } else {
            None
        };

        // Base class constructors initialize instance elements before parameter
        // defaults and body evaluation (ECMA-262 10.2.2 step 10).
        if is_class_ctor && !is_derived_ctor {
            self.emit_abc(op::InitInstanceElements, 0, 0, 0);
        }

        // 1. The scope of the function's own name.
        if info.name_var != NONE {
            let scope = info.outer_scope;
            self.s.scope = scope;
            if self.a.scopes[scope as usize].has_env {
                self.emit_push_env(scope);
            }
            self.allocate_registers(scope);
            self.init_var_with(info.name_var, op::LoadCallee);
            code_flags |= CodeFlags::NAMED_EXPRESSION;
        }

        // 2. The function scope: parameters (and, usually, the body's
        // variables).
        let scope = info.scope;
        self.s.scope = scope;
        if self.a.scopes[scope as usize].has_env {
            self.emit_push_env(scope);
        }
        // Simple parameters live in their argument registers.
        let scope_vars = self.a.scopes[scope as usize].vars.clone();
        if simple {
            for &id in &scope_vars {
                let var = &mut self.a.vars[id as usize];
                if var.kind == VarKind::Param && var.storage == Storage::Register {
                    var.reg = var.param_index;
                }
            }
        } else {
            for &id in &scope_vars {
                let var = &self.a.vars[id as usize];
                // A parameter no initialiser can see dead also stays in
                // its argument register, if it is a plain name.
                let index = var.param_index;
                if var.kind == VarKind::Param
                    && var.storage == Storage::Register
                    && !var.tdz
                    && index != NONE
                    && self.param_is_plain(params[index as usize])
                {
                    self.a.vars[id as usize].reg = index;
                }
            }
        }
        self.allocate_registers(scope);
        self.capture_this(unit);

        // 3. Parameters into their environment slots; the arguments object.
        let mut mapped = Vec::new();
        if simple {
            mapped = vec![NONE; nparams as usize];
            for &id in &scope_vars {
                let var = &self.a.vars[id as usize];
                if var.kind == VarKind::Param
                    && let Storage::Env(slot) = var.storage
                {
                    let index = var.param_index;
                    self.var_write(id, index as u8);
                    if let Some(entry) = mapped.get_mut(index as usize) {
                        *entry = slot;
                    }
                }
            }
        }
        if info.arguments != NONE {
            code_flags |= CodeFlags::KEEP_ARGUMENTS;
            if !strict && simple {
                code_flags |= CodeFlags::MAPPED_ARGUMENTS;
                code.mapped = mapped;
            }
            self.init_var_with(info.arguments, op::CreateArguments);
        }
        if has_rest {
            code_flags |= CodeFlags::KEEP_ARGUMENTS;
        }

        // 4. Defaults, rest, patterns: in order, each parameter dead until
        // its turn.
        if !simple {
            for (index, &param) in params.iter().enumerate() {
                self.bind_parameter(param, index as u8, index as u32);
            }
        }

        // 5. The body's own scope when the parameters contain expressions.
        let body_scope = info.body_scope;
        if body_scope != NONE {
            self.s.scope = body_scope;
            if self.a.scopes[body_scope as usize].has_env {
                self.emit_push_env(body_scope);
            }
            self.allocate_registers(body_scope);
            // A `var` that shares its name with a parameter starts with
            // the parameter's value; the others are undefined.
            let vars = self.a.scopes[body_scope as usize].vars.clone();
            for id in vars {
                let var = &self.a.vars[id as usize];
                if !matches!(var.kind, VarKind::Var | VarKind::Function) {
                    continue;
                }
                let atom = var.name;
                let is_register = var.storage == Storage::Register;
                match self.find_var(scope, atom) {
                    Some(param) => {
                        let mark = self.mark();
                        self.s.scope = scope;
                        let value = self.var_read(param, false);
                        self.s.scope = body_scope;
                        self.var_write(id, value);
                        self.release(mark);
                    }
                    None if is_register => {
                        let reg = self.a.vars[id as usize].reg as u8;
                        self.emit_abc(op::LoadUndef, reg, 0, 0);
                    }
                    None => {}
                }
            }
        } else {
            self.init_vars_undefined(scope);
        }

        // 6. Function declarations, then the body.
        if flags.contains(FunctionFlags::EXPRESSION_BODY) {
            let mark = self.mark();
            let value = self.expr_any(data.body);
            self.emit_return(Some(value));
            self.release(mark);
        } else if let NodeKind::FunctionBody { body } = self.p.kind(data.body) {
            let stmts = self.p.list(body).to_vec();
            self.declare_functions(stmts.clone());
            if is_generator {
                match async_body.as_mut() {
                    Some((start, record, _)) => {
                        self.emit_abc(op::GeneratorStart, *record, 1, 0);
                        *start = self.pc();
                    }
                    None => self.emit_abc(op::GeneratorStart, 0, 0, 0),
                }
            }
            self.stmts_with_disposal(stmts);
            self.emit_return(None);
        }
        if let Some((start, record, caught)) = async_body {
            let end = self.pc();
            let target = self.pc();
            if self.s.async_gen {
                self.emit_abc(op::AsyncGenReturn, caught, record, 1);
            } else {
                self.emit_abc(op::AsyncReturn, caught, record, 1);
            }
            if end > start {
                self.s.handlers.push(Handler {
                    start: start as u32,
                    end: end as u32,
                    target: target as u32,
                    reg: caught,
                });
            }
        }

        code.flags = CodeFlags(code_flags);
        self.finish_function(unit, code);
    }

    /// Returns from the function with the value in `value` (undefined when
    /// `None`); in an async function, settles its promise first.
    pub(super) fn emit_return(&mut self, value: Option<u8>) {
        let async_return = if self.s.async_gen {
            op::AsyncGenReturn
        } else {
            op::AsyncReturn
        };
        match (self.s.async_reg, value) {
            (Some(record), Some(value)) => self.emit_abc(async_return, value, record, 0),
            (Some(record), None) => {
                let scratch = record + 1;
                self.emit_abc(op::LoadUndef, scratch, 0, 0);
                self.emit_abc(async_return, scratch, record, 0);
            }
            (None, Some(value)) => self.emit_abc(op::Return, value, 0, 0),
            (None, None) => self.emit_abc(op::ReturnUndef, 0, 0, 0),
        }
    }

    /// Initialises variable `id` with the result of the one-register
    /// instruction `opcode` (`LoadCallee`, `CreateArguments`).
    fn init_var_with(&mut self, id: u32, opcode: u8) {
        let var = &self.a.vars[id as usize];
        if var.storage == Storage::Register && var.reg != NONE {
            let reg = var.reg as u8;
            self.emit_abc(opcode, reg, 0, 0);
        } else {
            let t = self.tmp();
            self.emit_abc(opcode, t, 0, 0);
            self.var_write(id, t);
            self.release(u32::from(t));
        }
    }

    /// A parameter that is a name, a name with a default, or a rest name.
    fn param_is_plain(&self, param: NodeId) -> bool {
        match self.p.kind(param) {
            NodeKind::BindingIdent(_) => true,
            NodeKind::WithDefault { target, .. } => {
                matches!(self.p.kind(target), NodeKind::BindingIdent(_))
            }
            NodeKind::Rest { argument } => {
                matches!(self.p.kind(argument), NodeKind::BindingIdent(_))
            }
            _ => false,
        }
    }

    /// Initialises one formal parameter from its argument register.
    fn bind_parameter(&mut self, param: NodeId, reg: u8, index: u32) {
        match self.p.kind(param) {
            NodeKind::Rest { argument } => {
                self.emit_abc(op::CreateRest, reg, index as u8, 0);
                self.bind_pattern(argument, reg, BindMode::Init);
            }
            NodeKind::WithDefault { target, default } => {
                let skip = self.jump_if(op::JumpIfNotUndef, reg);
                let hint = self.binding_name_hint(target);
                self.expr_named(default, reg, hint);
                self.patch(skip);
                self.bind_pattern(target, reg, BindMode::Init);
            }
            _ => self.bind_pattern(param, reg, BindMode::Init),
        }
    }

    /// Compiles a compiler-synthesised unit (default class constructor,
    /// class field initializer, or class static block).
    fn compile_synthetic(&mut self, unit: u32, synth: SynthUnit) {
        let info = self.a.funcs[unit as usize].clone();
        match synth {
            SynthUnit::DefaultBaseCtor { class_node } => {
                self.s = FnState {
                    unit,
                    scope: NONE,
                    strict: true,
                    max_reg: 1,
                    ..FnState::default()
                };
                self.emit_abc(op::InitInstanceElements, 0, 0, 0);
                self.emit_abc(op::ReturnUndef, 0, 0, 0);
                let span = self.p.span(class_node);
                let code = FunctionCode {
                    nparams: 0,
                    length: 0,
                    name: self.hints[unit as usize],
                    flags: CodeFlags(
                        CodeFlags::STRICT
                            | CodeFlags::CONSTRUCTOR
                            | CodeFlags::CLASS_CONSTRUCTOR
                            | CodeFlags::HAS_HOME_OBJECT
                            | CodeFlags::IN_FUNCTION,
                    ),
                    span: (span.start, span.end),
                    ..FunctionCode::default()
                };
                self.finish_function(unit, code);
            }
            SynthUnit::DefaultDerivedCtor { class_node } => {
                self.s = FnState {
                    unit,
                    scope: NONE,
                    strict: true,
                    max_reg: 1,
                    ..FnState::default()
                };
                self.emit_abc(op::DefaultSuperCall, 0, 0, 0);
                self.emit_abc(op::ReturnUndef, 0, 0, 0);
                let span = self.p.span(class_node);
                let code = FunctionCode {
                    nparams: 0,
                    length: 0,
                    name: self.hints[unit as usize],
                    flags: CodeFlags(
                        CodeFlags::STRICT
                            | CodeFlags::CONSTRUCTOR
                            | CodeFlags::CLASS_CONSTRUCTOR
                            | CodeFlags::DERIVED_CONSTRUCTOR
                            | CodeFlags::HAS_HOME_OBJECT
                            | CodeFlags::IN_FUNCTION
                            | CodeFlags::KEEP_ARGUMENTS,
                    ),
                    span: (span.start, span.end),
                    ..FunctionCode::default()
                };
                self.finish_function(unit, code);
            }
            SynthUnit::FieldInit {
                expr,
                computed,
                key,
            } => {
                let scope = info.scope;
                self.s = FnState {
                    unit,
                    scope,
                    strict: true,
                    next_reg: 1,
                    max_reg: 1,
                    ..FnState::default()
                };
                if self.a.scopes[scope as usize].has_env {
                    self.emit_push_env(scope);
                }
                self.allocate_registers(scope);
                self.capture_this(unit);
                let dst = self.tmp();
                if computed {
                    self.expr_named_key(expr, dst, 0);
                } else {
                    let hint = match self.p.kind(key) {
                        NodeKind::PrivateName(atom) => self.private_name_id(atom),
                        _ => self.key_name(key).unwrap_or(NONE),
                    };
                    self.expr_named(expr, dst, hint);
                }
                self.emit_abc(op::Return, dst, 0, 0);
                let span = self.p.span(expr);
                let code = FunctionCode {
                    nparams: 1,
                    length: 0,
                    name: NONE,
                    flags: CodeFlags(
                        CodeFlags::STRICT
                            | CodeFlags::METHOD
                            | CodeFlags::HAS_HOME_OBJECT
                            | CodeFlags::FIELD_INIT
                            | CodeFlags::IN_FUNCTION,
                    ),
                    span: (span.start, span.end),
                    ..FunctionCode::default()
                };
                self.finish_function(unit, code);
            }
            SynthUnit::StaticBlock { body } => {
                let scope = info.scope;
                self.s = FnState {
                    unit,
                    scope,
                    strict: true,
                    ..FnState::default()
                };
                if self.a.scopes[scope as usize].has_env {
                    self.emit_push_env(scope);
                }
                self.allocate_registers(scope);
                self.capture_this(unit);
                self.init_vars_undefined(scope);
                let stmts = self.p.list(body).to_vec();
                self.declare_functions(stmts.clone());
                self.stmts_with_disposal(stmts);
                self.emit_abc(op::ReturnUndef, 0, 0, 0);
                let span = match self.spans[unit as usize] {
                    (0, 0) => (0, 0),
                    s => s,
                };
                let code = FunctionCode {
                    nparams: 0,
                    length: 0,
                    name: NONE,
                    flags: CodeFlags(
                        CodeFlags::STRICT
                            | CodeFlags::METHOD
                            | CodeFlags::HAS_HOME_OBJECT
                            | CodeFlags::FIELD_INIT
                            | CodeFlags::IN_FUNCTION,
                    ),
                    span,
                    ..FunctionCode::default()
                };
                self.finish_function(unit, code);
            }
        }
    }

    /// Interns `"#<atom>"` into the script name table.
    pub(super) fn private_name_id(&mut self, atom: Atom) -> u32 {
        let raw = self.p.atoms().bytes(atom);
        let mut buf = Vec::with_capacity(1 + raw.len());
        buf.push(b'#');
        buf.extend_from_slice(raw);
        self.names.bytes(&buf)
    }

    /// Advances past the leading `static` keyword (and any following JS
    /// whitespace / comments) so `Function.prototype.toString` on a static
    /// class method returns the `MethodDefinition` text without `static`.
    pub(super) fn skip_static_prefix(&self, start: u32, end: u32) -> u32 {
        let Some(slice) = self.source.get(start as usize..end as usize) else {
            return start;
        };
        let Some(mut rest) = slice.strip_prefix("static") else {
            return start;
        };
        let mut offset = 6usize;
        loop {
            if let Some(ch) = rest.chars().next()
                && (ch.is_whitespace() || ch == '\u{FEFF}')
            {
                let len = ch.len_utf8();
                offset += len;
                rest = &rest[len..];
                continue;
            }
            if let Some(after) = rest.strip_prefix("//") {
                let mut skip = 2usize;
                for ch in after.chars() {
                    skip += ch.len_utf8();
                    if matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
                        break;
                    }
                }
                offset += skip;
                rest = &rest[skip..];
                continue;
            }
            if let Some(after) = rest.strip_prefix("/*")
                && let Some(close) = after.find("*/")
            {
                let skip = 2 + close + 2;
                offset += skip;
                rest = &rest[skip..];
                continue;
            }
            break;
        }
        start.saturating_add(offset as u32)
    }

    /// The name an anonymous function assigned to this binding gets.
    fn binding_name_hint(&mut self, target: NodeId) -> u32 {
        match self.p.kind(target) {
            NodeKind::BindingIdent(atom) | NodeKind::Ident(atom) => self.name(atom),
            _ => NONE,
        }
    }
}

/// How a pattern's leaves receive their values.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BindMode {
    /// Initialisation of a `let`, `const`, parameter or catch parameter.
    Init,
    /// A `var` declaration: a plain store to the binding the name resolves
    /// to.
    Var,
    /// Assignment to existing targets.
    Assign,
}

/// Resolution of a binding identifier that the analysis left unresolved
/// (should not happen): by name.
pub(crate) fn res_or_dynamic(res: Res) -> Res {
    match res {
        Res::None => Res::Dynamic,
        other => other,
    }
}

/// The source text of a function declaration is the declaration; of other
/// functions it is set where they are compiled (`set_span`).
fn declaration_spans(program: &Program, units: usize) -> Vec<(u32, u32)> {
    let mut spans = vec![(0, 0); units];
    for node in &program.nodes {
        if let NodeKind::FunctionDecl(id) = node.kind
            && let Some(slot) = spans.get_mut(Analysis::unit(id) as usize)
        {
            *slot = (node.span.start, node.span.end);
        }
    }
    spans
}
