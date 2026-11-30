//! Scope analysis: the first pass of the compiler.
//!
//! The parser exports no scope information, so this pass walks the tree
//! once, builds the scopes, records every declaration, and then resolves
//! every identifier reference to one of:
//!
//! * a *variable* of an enclosing scope, which the second pass keeps in a
//!   register (no closure captures it) or in an environment slot;
//! * a *global*: a property of the global object or a binding of the global
//!   lexical environment, looked up by name at run time;
//! * a *dynamic* name: looked up by name through the environment chain at
//!   run time, because a `with` statement or a sloppy direct `eval` stands
//!   between the reference and its declaration, or because the reference is
//!   in eval code and points outside it.
//!
//! It also decides where each variable lives, which references need a
//! temporal-dead-zone check, and where Annex B.3.3 applies.

use crate::ast::{
    FuncId, FunctionFlags, MethodKind, NodeId, NodeKind, NodeList, Program, VarKind as DeclKind,
};
use crate::atom::{Atom, atoms};
use crate::heap::shape::IntMap;
use crate::heap::{PRIV_ACCESSOR, PRIV_FIELD, PRIV_METHOD};

pub(crate) const NONE: u32 = u32::MAX;

/// Most variables a function keeps in registers; the rest live in
/// environments, which have no such limit.
const MAX_REGISTER_VARS: u32 = 120;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ScopeKind {
    /// Top level of a script: `var` and functions are properties of the
    /// global object, `let` and `const` live in the global lexical
    /// environment. Nothing is static here.
    Global,
    /// Top level of eval code. Holds its lexical declarations and, in
    /// strict code, its `var`s.
    EvalTop,
    /// Top level of a module: every declaration and import, all in the
    /// module environment, which importers read.
    Module,
    /// Parameters of a function and, unless the parameters contain
    /// expressions, its body's top-level declarations.
    Function,
    /// Top-level declarations of a function body whose parameters contain
    /// expressions (10.2.11 step 28).
    FunctionBody,
    /// The name of a named function expression.
    FuncName,
    Block,
    Catch,
    /// The `let`/`const` of a `for`, `for-in` or `for-of` head.
    For,
    Switch,
    With,
    /// Inner immutable lexical scope for a class's own name.
    Class,
    /// Private name scope of a class body (`Kind::PrivateEnv`).
    ClassPrivate,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum VarKind {
    Var,
    Param,
    /// Function declaration at the top level of a function (like `var`).
    Function,
    Let,
    Const,
    /// Function declaration in a block (like `let`, initialised on entry).
    BlockFunction,
    /// Simple catch parameter.
    Catch,
    /// Name of a named function expression: immutable, assignment is
    /// ignored in sloppy code.
    FuncName,
    /// The implicit `arguments` object.
    Arguments,
    /// `this`, `new.target`, callee of the nearest ordinary function, captured for
    /// its arrow functions and direct `eval`.
    This,
    NewTarget,
    Callee,
    /// A class private name (`#x`) in `ScopeKind::ClassPrivate`.
    Private,
    /// A binding made by an `import` declaration; its slot holds what it
    /// stands for (`op::ImportDeref`).
    Import,
}

impl VarKind {
    /// Declared by `let`, `const`, a block-level function or a pattern in
    /// a catch clause: clashes with a `var` of the same name.
    pub(crate) fn is_lexical(self) -> bool {
        matches!(self, VarKind::Let | VarKind::Const | VarKind::BlockFunction)
    }
}

/// Where a variable lives at run time.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Storage {
    /// A register, assigned by the emitter when the scope is entered.
    Register,
    /// Slot of the scope's environment record.
    Env(u32),
}

#[derive(Clone, Debug)]
pub(crate) struct VarData {
    pub name: Atom,
    pub kind: VarKind,
    pub scope: u32,
    /// Referenced from another function than the one that declares it.
    pub captured: bool,
    pub storage: Storage,
    /// Some reference may run before the declaration: the binding starts
    /// uninitialised and those references are checked.
    pub tdz: bool,
    /// Has a temporal dead zone at all (`let`, `const`, parameters of a
    /// non-simple list).
    pub has_tdz: bool,
    /// End of the declaration in the source; a reference in the same
    /// function after this needs no check.
    pub decl_end: u32,
    /// For a parameter: its position. For others, unused.
    pub param_index: u32,
    /// For `VarKind::Private`: `PRIV_FIELD`, `PRIV_METHOD`, or `PRIV_ACCESSOR`.
    pub priv_kind: u8,
    /// Register, once the emitter has assigned one.
    pub reg: u32,
}

#[derive(Clone, Debug)]
pub(crate) struct ScopeData {
    pub kind: ScopeKind,
    pub parent: u32,
    /// Compile unit the scope belongs to (index into `Analysis::funcs`).
    pub func: u32,
    pub vars: Vec<u32>,
    /// Lookups cross this scope only at run time: a `with`, or a variable
    /// scope a sloppy direct eval may add to.
    pub dynamic: bool,
    /// Every variable lives in the environment (a `with` or direct eval
    /// below may look them up by name; or there are too many).
    pub force_env: bool,
    /// The scope has an environment record at run time.
    pub has_env: bool,
    pub env_slots: u32,
    /// Declared directly in the case block of a `switch`.
    pub in_switch: bool,
    /// Strict code.
    pub strict: bool,
}

/// What an identifier (or `this`, `new.target`) refers to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Res {
    None,
    /// A variable; `check` asks for a temporal-dead-zone test.
    Var {
        id: u32,
        check: bool,
    },
    Global,
    Dynamic,
}

/// Resolution of a `#private` reference.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PrivateRes {
    None,
    /// Resolved to `VarData` id in an enclosing `ScopeKind::ClassPrivate`.
    Var(u32),
    /// Direct `eval` referencing a private name from outside the eval code.
    Dynamic,
}

/// Compiler-synthesised function unit (not backed by a `FuncId` in the AST).
#[derive(Clone, Copy, Debug)]
pub(crate) enum SynthUnit {
    DefaultBaseCtor {
        class_node: NodeId,
    },
    DefaultDerivedCtor {
        class_node: NodeId,
    },
    FieldInit {
        expr: NodeId,
        computed: bool,
        key: NodeId,
    },
    StaticBlock {
        body: NodeList,
    },
}

/// Declarations the run time instantiates by name before the code of a
/// script or of sloppy eval code runs (16.1.7, 19.2.1.3).
#[derive(Clone, Debug, Default)]
pub(crate) struct TopDecls {
    /// `var` names (function names not included), in source order, unique.
    pub vars: Vec<Atom>,
    /// Top-level function declarations in source order; for a name
    /// declared twice only the last entry is to be instantiated.
    pub functions: Vec<(Atom, FuncId)>,
    /// Global `let`/`const`/`class` names with their constness. Scripts only.
    pub lexical: Vec<(Atom, bool)>,
    /// Annex B.3.3.2 and B.3.3.3 candidates: block-level functions to be
    /// `var`-declared as undefined when that is allowed.
    pub annex_functions: Vec<Atom>,
}

#[derive(Clone, Debug)]
pub(crate) struct FuncInfo {
    /// Outermost scope of the unit (`FuncName` if there is one).
    pub outer_scope: u32,
    /// The `Function`, `Global` or `EvalTop` scope.
    pub scope: u32,
    /// The separate body scope, if the parameters contain expressions.
    pub body_scope: u32,
    pub flags: FunctionFlags,
    /// Contains a direct eval call (itself, not only nested functions).
    pub has_eval: bool,
    /// The implicit `arguments` variable, if it is needed.
    pub arguments: u32,
    /// Captured `this` / `new.target` / callee (for nested arrows & direct eval), if any.
    pub this_var: u32,
    pub new_target_var: u32,
    pub callee_var: u32,
    /// The self-name variable of a named function expression.
    pub name_var: u32,
    /// Enclosing unit.
    pub parent: u32,
    /// True for class field initializers and static blocks (forbids implicit `arguments`).
    pub is_field_init: bool,
    /// Present for compiler-synthesised units (default constructors, field inits, static blocks).
    pub synth: Option<SynthUnit>,
    pub decls: TopDecls,
}

pub(crate) struct Analysis {
    pub scopes: Vec<ScopeData>,
    pub vars: Vec<VarData>,
    /// Unit 0 is the top level; unit `i + 1` is `FuncId` `i`; synthetic units follow.
    pub funcs: Vec<FuncInfo>,
    /// Scope created by a node (block, loop, catch, switch, with).
    pub node_scope: IntMap<u32, u32>,
    /// Synthetic unit created for a node (class default ctor, field init, static block).
    pub node_unit: IntMap<u32, u32>,
    /// Class node -> `(class_scope, inner_name_var, private_scope)` (any may be `NONE`).
    pub class_scopes: IntMap<u32, (u32, u32, u32)>,
    /// Resolution of `#private` references (`PrivateMember`, `PrivateIn`, private members).
    pub private_res: IntMap<u32, PrivateRes>,
    /// Resolution of `Ident`, `BindingIdent`, `This` and `NewTarget`
    /// nodes, by node index.
    res: Vec<Res>,
    /// Per node: the subtree assigns to or updates something.
    assigns: Vec<u64>,
    /// Annex B.3.3: block-level function declaration node -> the `var`
    /// binding its value is copied to when the declaration is evaluated
    /// (`Res::Var`, `Res::Global` or `Res::Dynamic`).
    pub annex_b: IntMap<u32, Res>,
}

impl Analysis {
    #[inline]
    pub(crate) fn res(&self, node: NodeId) -> Res {
        self.res.get(node.index()).copied().unwrap_or(Res::None)
    }

    #[inline]
    pub(crate) fn private_res(&self, node: NodeId) -> PrivateRes {
        self.private_res
            .get(&(node.index() as u32))
            .copied()
            .unwrap_or(PrivateRes::None)
    }

    #[inline]
    pub(crate) fn has_assign(&self, node: NodeId) -> bool {
        let i = node.index();
        self.assigns
            .get(i / 64)
            .is_some_and(|w| w & (1 << (i % 64)) != 0)
    }

    pub(crate) fn unit(func: FuncId) -> u32 {
        func.index() as u32 + 1
    }

    /// Number of environment records between a scope (inclusive) and the
    /// scope of a variable (exclusive), i.e. how many parents to follow.
    pub(crate) fn hops(&self, from: u32, to: u32) -> u32 {
        let mut hops = 0;
        let mut scope = from;
        while scope != to && scope != NONE {
            if self.scopes[scope as usize].has_env {
                hops += 1;
            }
            scope = self.scopes[scope as usize].parent;
        }
        hops
    }
}

/// What the top level is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum TopKind {
    Script,
    /// Direct or indirect eval; `strict` is the strictness of the eval code.
    Eval,
    Module,
}

struct Reference {
    node: u32,
    scope: u32,
    func: u32,
    name: Atom,
    pos: u32,
}

struct PrivateRef {
    node: u32,
    scope: u32,
    name: Atom,
}

struct AnnexCandidate {
    node: u32,
    /// The block scope that declares the function.
    scope: u32,
    name: Atom,
}

struct Walker<'p> {
    p: &'p Program,
    a: Analysis,
    scope: u32,
    func: u32,
    strict: bool,
    refs: Vec<Reference>,
    private_refs: Vec<PrivateRef>,
    annex: Vec<AnnexCandidate>,
    /// Address of a local of the entry frame, to measure recursion.
    stack_base: usize,
    stack_limit: usize,
    pub overflow: bool,
}

#[inline(always)]
pub(crate) fn stack_pointer() -> usize {
    let marker = 0u8;
    std::hint::black_box(&marker) as *const u8 as usize
}

/// Runs the analysis. `Err(())` when the recursion would exceed
/// `stack_limit` bytes of call stack; the caller retries on a larger stack.
pub(crate) fn analyse(p: &Program, top: TopKind, stack_limit: usize) -> Result<Analysis, ()> {
    let nodes = p.node_count();
    let mut w = Walker {
        p,
        a: Analysis {
            scopes: Vec::new(),
            vars: Vec::new(),
            funcs: Vec::with_capacity(p.functions().len() + 1),
            node_scope: IntMap::default(),
            node_unit: IntMap::default(),
            class_scopes: IntMap::default(),
            private_res: IntMap::default(),
            res: vec![Res::None; nodes],
            assigns: vec![0; nodes.div_ceil(64)],
            annex_b: IntMap::default(),
        },
        scope: NONE,
        func: 0,
        strict: p.strict,
        refs: Vec::new(),
        private_refs: Vec::new(),
        annex: Vec::new(),
        stack_base: stack_pointer(),
        stack_limit,
        overflow: false,
    };
    let placeholder = FuncInfo {
        outer_scope: NONE,
        scope: NONE,
        body_scope: NONE,
        flags: FunctionFlags::default(),
        has_eval: false,
        arguments: NONE,
        this_var: NONE,
        new_target_var: NONE,
        callee_var: NONE,
        name_var: NONE,
        parent: NONE,
        is_field_init: false,
        synth: None,
        decls: TopDecls::default(),
    };
    w.a.funcs = vec![placeholder; p.functions().len() + 1];
    let kind = match top {
        TopKind::Script => ScopeKind::Global,
        TopKind::Eval => ScopeKind::EvalTop,
        TopKind::Module => ScopeKind::Module,
    };
    if top == TopKind::Module {
        w.strict = true;
    }
    let scope = w.push_scope(kind);
    if top == TopKind::Module {
        w.a.scopes[scope as usize].force_env = true;
        w.a.funcs[0].flags.insert(FunctionFlags::STRICT);
    }
    w.a.funcs[0].scope = scope;
    w.a.funcs[0].outer_scope = scope;
    if p.strict {
        w.a.funcs[0].flags.insert(FunctionFlags::STRICT);
    }
    for &stmt in p.body() {
        w.stmt(stmt);
    }
    w.finish_function_annex(0);
    if w.overflow {
        return Err(());
    }
    w.resolve_all();
    w.resolve_private_all();
    w.assign_storage();
    Ok(w.a)
}

impl Walker<'_> {
    fn push_scope(&mut self, kind: ScopeKind) -> u32 {
        let id = self.a.scopes.len() as u32;
        self.a.scopes.push(ScopeData {
            kind,
            parent: self.scope,
            func: self.func,
            vars: Vec::new(),
            dynamic: kind == ScopeKind::With,
            force_env: false,
            has_env: false,
            env_slots: 0,
            in_switch: kind == ScopeKind::Switch,
            strict: self.strict,
        });
        self.scope = id;
        id
    }

    fn pop_scope(&mut self) {
        self.scope = self.a.scopes[self.scope as usize].parent;
    }

    fn node_scope(&mut self, node: NodeId, kind: ScopeKind) -> u32 {
        let id = self.push_scope(kind);
        self.a.node_scope.insert(node.index() as u32, id);
        id
    }

    fn find_in_scope(&self, scope: u32, name: Atom) -> Option<u32> {
        self.a.scopes[scope as usize]
            .vars
            .iter()
            .copied()
            .find(|&v| self.a.vars[v as usize].name == name)
    }

    fn declare_in(&mut self, scope: u32, name: Atom, kind: VarKind, decl_end: u32) -> u32 {
        if let Some(existing) = self.find_in_scope(scope, name) {
            let var = &mut self.a.vars[existing as usize];
            // A function declaration overrides `var` of the same name; a
            // parameter stays a parameter.
            if kind == VarKind::Function && var.kind == VarKind::Var {
                var.kind = VarKind::Function;
            }
            if var.kind == VarKind::Arguments && kind != VarKind::Var {
                // A function or lexical declaration named `arguments`
                // replaces the arguments object.
                var.kind = kind;
                var.has_tdz = matches!(kind, VarKind::Let | VarKind::Const);
                var.decl_end = decl_end;
                let unit = self.a.scopes[scope as usize].func as usize;
                self.a.funcs[unit].arguments = NONE;
            }
            return existing;
        }
        let id = self.a.vars.len() as u32;
        let has_tdz = matches!(kind, VarKind::Let | VarKind::Const);
        self.a.vars.push(VarData {
            name,
            kind,
            scope,
            captured: false,
            storage: Storage::Register,
            tdz: false,
            has_tdz,
            decl_end,
            param_index: NONE,
            priv_kind: 0,
            reg: NONE,
        });
        self.a.scopes[scope as usize].vars.push(id);
        id
    }

    /// The scope that receives `var` declarations made in `scope`.
    fn var_scope(&self, mut scope: u32) -> u32 {
        loop {
            let data = &self.a.scopes[scope as usize];
            if matches!(
                data.kind,
                ScopeKind::Global
                    | ScopeKind::EvalTop
                    | ScopeKind::Module
                    | ScopeKind::Function
                    | ScopeKind::FunctionBody
            ) {
                // A function with a separate body scope: `var`s go to the
                // body scope, which is where we come from unless we are in
                // the parameters.
                return scope;
            }
            scope = data.parent;
        }
    }

    fn top_decls(&mut self) -> &mut TopDecls {
        let func = self.func as usize;
        &mut self.a.funcs[func].decls
    }

    /// Declares a `var` name seen in the current scope.
    fn declare_var(&mut self, node: NodeId, name: Atom) {
        let target = self.var_scope(self.scope);
        match self.a.scopes[target as usize].kind {
            ScopeKind::Global => {
                let decls = self.top_decls();
                if !decls.vars.contains(&name) {
                    decls.vars.push(name);
                }
            }
            ScopeKind::EvalTop if !self.a.scopes[target as usize].strict => {
                let decls = self.top_decls();
                if !decls.vars.contains(&name) {
                    decls.vars.push(name);
                }
            }
            _ => {
                self.declare_in(target, name, VarKind::Var, 0);
            }
        }
        // The initialiser assigns through an ordinary reference from here:
        // it may land on a catch parameter or a `with` object first.
        self.reference(node, name);
    }

    fn reference(&mut self, node: NodeId, name: Atom) {
        self.refs.push(Reference {
            node: node.index() as u32,
            scope: self.scope,
            func: self.func,
            name,
            pos: self.p.span(node).start,
        });
    }

    fn mark_assign(&mut self, node: NodeId) {
        let i = node.index();
        self.a.assigns[i / 64] |= 1 << (i % 64);
    }

    /// Propagates the "assigns" bit of a child to its parent.
    fn inherit(&mut self, parent: NodeId, child: NodeId) {
        if self.a.has_assign(child) {
            self.mark_assign(parent);
        }
    }

    fn enter(&mut self) -> bool {
        if self.overflow {
            return false;
        }
        if self.stack_base.abs_diff(stack_pointer()) > self.stack_limit {
            self.overflow = true;
            return false;
        }
        true
    }

    // ----- declarations in patterns -----

    /// Declares the names a binding pattern binds and walks the
    /// expressions inside it (defaults, computed keys).
    fn binding(&mut self, node: NodeId, kind: Option<DeclKind>, decl_end: u32) {
        if !self.enter() {
            return;
        }
        match self.p.kind(node) {
            NodeKind::BindingIdent(name) => match kind {
                Some(DeclKind::Var) => self.declare_var(node, name),
                Some(lexical) => {
                    let is_const = lexical != DeclKind::Let;
                    if self.a.scopes[self.scope as usize].kind == ScopeKind::Global {
                        // Global lexical declarations are instantiated and
                        // found by name.
                        let decls = self.top_decls();
                        if !decls.lexical.iter().any(|(n, _)| *n == name) {
                            decls.lexical.push((name, is_const));
                        }
                        self.a.res[node.index()] = Res::Global;
                    } else {
                        let kind = if is_const {
                            VarKind::Const
                        } else {
                            VarKind::Let
                        };
                        let var = self.declare_in(self.scope, name, kind, decl_end);
                        self.a.res[node.index()] = Res::Var {
                            id: var,
                            check: false,
                        };
                    }
                }
                // Parameters and catch parameters are declared by the caller.
                None => {}
            },
            NodeKind::ArrayPattern { elements } => {
                for &element in self.p.list(elements) {
                    self.binding(element, kind, decl_end);
                }
            }
            NodeKind::ObjectPattern { properties } => {
                for &property in self.p.list(properties) {
                    match self.p.kind(property) {
                        NodeKind::Property { key, value, flags } => {
                            if flags.computed {
                                self.expr(key);
                            }
                            self.binding(value, kind, decl_end);
                        }
                        _ => self.binding(property, kind, decl_end),
                    }
                }
            }
            NodeKind::WithDefault { target, default } => {
                self.binding(target, kind, decl_end);
                self.expr(default);
            }
            NodeKind::Rest { argument } => self.binding(argument, kind, decl_end),
            NodeKind::Elision => {}
            // Assignment patterns have expression leaves.
            _ => self.expr(node),
        }
    }

    /// Declares each name of a parameter or catch-parameter pattern with
    /// `kind` in the current scope. `decl_end` is where the element that
    /// holds the name ends (its default included): references before that
    /// see the name dead.
    fn declare_pattern_names(
        &mut self,
        node: NodeId,
        kind: VarKind,
        has_tdz: bool,
        index: u32,
        decl_end: u32,
    ) {
        if !self.enter() {
            return;
        }
        match self.p.kind(node) {
            NodeKind::BindingIdent(name) => {
                let var = self.declare_in(self.scope, name, kind, decl_end);
                let data = &mut self.a.vars[var as usize];
                data.has_tdz |= has_tdz;
                data.decl_end = decl_end;
                if kind == VarKind::Param {
                    // Of duplicate names the last parameter wins.
                    data.param_index = index;
                    data.kind = VarKind::Param;
                }
                self.a.res[node.index()] = Res::Var {
                    id: var,
                    check: false,
                };
            }
            NodeKind::ArrayPattern { elements } => {
                for &element in self.p.list(elements) {
                    let end = self.p.span(element).end;
                    self.declare_pattern_names(element, kind, has_tdz, NONE, end);
                }
            }
            NodeKind::ObjectPattern { properties } => {
                for &property in self.p.list(properties) {
                    let end = self.p.span(property).end;
                    match self.p.kind(property) {
                        NodeKind::Property { value, .. } => {
                            self.declare_pattern_names(value, kind, has_tdz, NONE, end);
                        }
                        _ => self.declare_pattern_names(property, kind, has_tdz, NONE, end),
                    }
                }
            }
            NodeKind::WithDefault { target, .. } => {
                self.declare_pattern_names(target, kind, has_tdz, index, decl_end);
            }
            NodeKind::Rest { argument } => {
                self.declare_pattern_names(argument, kind, has_tdz, index, decl_end);
            }
            _ => {}
        }
    }

    // ----- functions -----

    fn pattern_has_expression(&self, node: NodeId) -> bool {
        match self.p.kind(node) {
            NodeKind::WithDefault { .. } => true,
            NodeKind::ArrayPattern { elements } => self
                .p
                .list(elements)
                .iter()
                .any(|&e| self.pattern_has_expression(e)),
            NodeKind::ObjectPattern { properties } => {
                self.p
                    .list(properties)
                    .iter()
                    .any(|&property| match self.p.kind(property) {
                        NodeKind::Property { value, flags, .. } => {
                            flags.computed || self.pattern_has_expression(value)
                        }
                        other => matches!(other, NodeKind::Rest { argument } if self.pattern_has_expression(argument)),
                    })
            }
            NodeKind::Rest { argument } => self.pattern_has_expression(argument),
            _ => false,
        }
    }

    /// Analyses a function: its scopes, parameters and body. `self_name`
    /// asks for the scope of a named function expression.
    fn function(&mut self, id: FuncId, self_name: bool) {
        if !self.enter() {
            return;
        }
        let data = *self.p.function(id);
        let unit = Analysis::unit(id);
        let saved = (self.scope, self.func, self.strict);
        let parent_func = self.func;
        self.func = unit;
        self.strict = data.flags.contains(FunctionFlags::STRICT);

        let mut outer = NONE;
        let mut name_var = NONE;
        if self_name && let Some(name) = data.name {
            outer = self.push_scope(ScopeKind::FuncName);
            name_var = self.declare_in(outer, name, VarKind::FuncName, 0);
        }
        let scope = self.push_scope(ScopeKind::Function);
        if outer == NONE {
            outer = scope;
        }
        let simple = data.flags.contains(FunctionFlags::SIMPLE_PARAMS);
        let params: Vec<NodeId> = self.p.list(data.params).to_vec();
        for (index, &param) in params.iter().enumerate() {
            let end = self.p.span(param).end;
            self.declare_pattern_names(param, VarKind::Param, !simple, index as u32, end);
        }
        {
            let info = &mut self.a.funcs[unit as usize];
            info.outer_scope = outer;
            info.scope = scope;
            info.flags = data.flags;
            info.parent = parent_func;
            info.name_var = name_var;
        }
        let has_expressions = !simple && params.iter().any(|&p| self.pattern_has_expression(p));
        if !simple {
            // Defaults and computed keys are evaluated in the parameter
            // scope, in order.
            for &param in &params {
                self.binding(param, None, 0);
            }
        }
        let mut body_scope = NONE;
        if has_expressions {
            body_scope = self.push_scope(ScopeKind::FunctionBody);
            self.a.funcs[unit as usize].body_scope = body_scope;
        }
        if data.flags.contains(FunctionFlags::EXPRESSION_BODY) {
            self.expr(data.body);
        } else if let NodeKind::FunctionBody { body } = self.p.kind(data.body) {
            for &stmt in self.p.list(body) {
                self.stmt(stmt);
            }
        }
        self.finish_function_annex(unit);
        if body_scope != NONE {
            self.pop_scope();
        }
        (self.scope, self.func, self.strict) = saved;
    }

    /// Decides Annex B.3.3 for the block-level functions of the unit that
    /// just ended (all its declarations are known now).
    fn finish_function_annex(&mut self, unit: u32) {
        let candidates: Vec<AnnexCandidate> = {
            let mut mine = Vec::new();
            let mut rest = Vec::new();
            for c in self.annex.drain(..) {
                if self.a.scopes[c.scope as usize].func == unit {
                    mine.push(c);
                } else {
                    rest.push(c);
                }
            }
            self.annex = rest;
            mine
        };
        for candidate in candidates {
            // B.3.2.1: not for a function named `arguments` inside a
            // function that has an arguments object, which counts as a
            // parameter (10.2.11 step 22.f). It has one unless it is an
            // arrow function or, without parameter expressions, declares a
            // function of that name at its top level.
            if candidate.name == atoms::ARGUMENTS && unit != 0 {
                let info = &self.a.funcs[unit as usize];
                let arrow = info.flags.contains(FunctionFlags::ARROW);
                let has_expressions = info.body_scope != NONE;
                let declared = self
                    .find_in_scope(info.scope, atoms::ARGUMENTS)
                    .is_some_and(|v| self.a.vars[v as usize].kind == VarKind::Function);
                if !arrow && (has_expressions || !declared) {
                    continue;
                }
            }
            // Would `var name` at the function declaration be an early
            // error? Look at every scope between the block and the
            // variable scope.
            let mut scope = self.a.scopes[candidate.scope as usize].parent;
            let mut blocked = false;
            let target;
            loop {
                let data = &self.a.scopes[scope as usize];
                let is_var_scope = matches!(
                    data.kind,
                    ScopeKind::Global
                        | ScopeKind::EvalTop
                        | ScopeKind::Function
                        | ScopeKind::FunctionBody
                );
                if let Some(var) = self.find_in_scope(scope, candidate.name) {
                    let kind = self.a.vars[var as usize].kind;
                    if kind.is_lexical() || (is_var_scope && kind == VarKind::Param) {
                        blocked = true;
                    }
                }
                if is_var_scope {
                    target = scope;
                    break;
                }
                scope = data.parent;
            }
            // A body scope sits below the parameters; a parameter of the
            // same name also blocks.
            if self.a.scopes[target as usize].kind == ScopeKind::FunctionBody {
                let params = self.a.scopes[target as usize].parent;
                if let Some(var) = self.find_in_scope(params, candidate.name)
                    && self.a.vars[var as usize].kind == VarKind::Param
                {
                    blocked = true;
                }
            }
            if blocked {
                continue;
            }
            let res = match self.a.scopes[target as usize].kind {
                ScopeKind::Global => {
                    let lexical = self.a.funcs[unit as usize]
                        .decls
                        .lexical
                        .iter()
                        .any(|(n, _)| *n == candidate.name);
                    if lexical {
                        continue;
                    }
                    let decls = &mut self.a.funcs[unit as usize].decls;
                    if !decls.annex_functions.contains(&candidate.name) {
                        decls.annex_functions.push(candidate.name);
                    }
                    Res::Global
                }
                ScopeKind::EvalTop if !self.a.scopes[target as usize].strict => {
                    let decls = &mut self.a.funcs[unit as usize].decls;
                    if !decls.annex_functions.contains(&candidate.name) {
                        decls.annex_functions.push(candidate.name);
                    }
                    Res::Dynamic
                }
                _ => {
                    let var = self.declare_in(target, candidate.name, VarKind::Var, 0);
                    Res::Var {
                        id: var,
                        check: false,
                    }
                }
            };
            self.a.annex_b.insert(candidate.node, res);
        }
    }

    // ----- statements -----

    fn stmt(&mut self, node: NodeId) {
        if !self.enter() {
            return;
        }
        let p = self.p;
        match p.kind(node) {
            NodeKind::VarDecl { kind, declarations } => {
                for &declarator in p.list(declarations) {
                    if let NodeKind::Declarator { target, init } = p.kind(declarator) {
                        // The names are in scope (and dead) while the
                        // initialiser runs.
                        self.binding(target, Some(kind), p.span(declarator).end);
                        if let Some(init) = init {
                            self.expr(init);
                        }
                    }
                }
            }
            NodeKind::FunctionDecl(id) => {
                let data = p.function(id);
                let name = data.name.unwrap_or(atoms::STAR_DEFAULT);
                let plain = !data.flags.contains(FunctionFlags::ASYNC)
                    && !data.flags.contains(FunctionFlags::GENERATOR);
                let scope_kind = self.a.scopes[self.scope as usize].kind;
                match scope_kind {
                    ScopeKind::Global => {
                        self.top_decls().functions.push((name, id));
                    }
                    ScopeKind::EvalTop if !self.strict => {
                        self.top_decls().functions.push((name, id));
                    }
                    ScopeKind::EvalTop
                    | ScopeKind::Module
                    | ScopeKind::Function
                    | ScopeKind::FunctionBody => {
                        self.declare_in(self.scope, name, VarKind::Function, 0);
                    }
                    _ => {
                        self.declare_in(self.scope, name, VarKind::BlockFunction, 0);
                        if !self.strict && plain {
                            self.annex.push(AnnexCandidate {
                                node: node.index() as u32,
                                scope: self.scope,
                                name,
                            });
                        }
                    }
                }
                self.function(id, false);
            }
            NodeKind::ClassDecl {
                name,
                superclass,
                body,
            } => {
                self.class_def(node, name, superclass, body, true);
            }
            NodeKind::Empty | NodeKind::Debugger => {}
            NodeKind::Block { body } => {
                self.node_scope(node, ScopeKind::Block);
                for &stmt in p.list(body) {
                    self.stmt(stmt);
                }
                self.pop_scope();
            }
            NodeKind::ExprStmt { expr, .. } => self.expr(expr),
            NodeKind::If {
                test,
                consequent,
                alternate,
            } => {
                self.expr(test);
                self.stmt(consequent);
                if let Some(alternate) = alternate {
                    self.stmt(alternate);
                }
            }
            NodeKind::For { head, body } => {
                self.node_scope(node, ScopeKind::For);
                if let NodeKind::ForHead { init, test, update } = p.kind(head) {
                    if let Some(init) = init {
                        if matches!(p.kind(init), NodeKind::VarDecl { .. }) {
                            self.stmt(init);
                        } else {
                            self.expr(init);
                        }
                    }
                    if let Some(test) = test {
                        self.expr(test);
                    }
                    if let Some(update) = update {
                        self.expr(update);
                    }
                }
                self.stmt(body);
                self.pop_scope();
            }
            NodeKind::ForIn { left, right, body }
            | NodeKind::ForOf {
                left, right, body, ..
            } => {
                self.node_scope(node, ScopeKind::For);
                if let NodeKind::VarDecl { kind, declarations } = p.kind(left) {
                    for &declarator in p.list(declarations) {
                        if let NodeKind::Declarator { target, init } = p.kind(declarator) {
                            // The loop variables are dead while the right
                            // side is evaluated.
                            self.binding(target, Some(kind), p.span(right).end);
                            if let Some(init) = init {
                                self.expr(init);
                            }
                        }
                    }
                } else {
                    self.target(left);
                }
                self.expr(right);
                self.stmt(body);
                self.pop_scope();
            }
            NodeKind::While { test, body } => {
                self.expr(test);
                self.stmt(body);
            }
            NodeKind::DoWhile { body, test } => {
                self.stmt(body);
                self.expr(test);
            }
            NodeKind::Return { argument } => {
                if let Some(argument) = argument {
                    self.expr(argument);
                }
            }
            NodeKind::Break { .. } | NodeKind::Continue { .. } => {}
            NodeKind::Throw { argument } => self.expr(argument),
            NodeKind::Try {
                block,
                handler,
                finalizer,
            } => {
                self.stmt(block);
                if let Some(handler) = handler
                    && let NodeKind::Catch { param, body } = p.kind(handler)
                {
                    self.node_scope(handler, ScopeKind::Catch);
                    if let Some(param) = param {
                        let simple = matches!(p.kind(param), NodeKind::BindingIdent(_));
                        let kind = if simple { VarKind::Catch } else { VarKind::Let };
                        let end = p.span(param).end;
                        self.declare_pattern_names(param, kind, false, NONE, end);
                        if !simple {
                            self.binding(param, None, 0);
                        }
                    }
                    self.stmt(body);
                    self.pop_scope();
                }
                if let Some(finalizer) = finalizer {
                    self.stmt(finalizer);
                }
            }
            NodeKind::Switch {
                discriminant,
                cases,
            } => {
                self.expr(discriminant);
                self.node_scope(node, ScopeKind::Switch);
                for &case in p.list(cases) {
                    if let NodeKind::Case { test, body } = p.kind(case) {
                        if let Some(test) = test {
                            self.expr(test);
                        }
                        for &stmt in p.list(body) {
                            self.stmt(stmt);
                        }
                    }
                }
                self.pop_scope();
            }
            NodeKind::Labeled { body, .. } => self.stmt(body),
            NodeKind::With { object, body } => {
                self.expr(object);
                self.force_env_from(self.scope);
                self.node_scope(node, ScopeKind::With);
                self.stmt(body);
                self.pop_scope();
            }
            NodeKind::ImportDecl { specifiers, .. } => {
                for &spec in p.list(specifiers) {
                    let local = match p.kind(spec) {
                        NodeKind::ImportDefault { local }
                        | NodeKind::ImportNamespace { local }
                        | NodeKind::ImportNamed { local, .. } => local,
                        _ => continue,
                    };
                    self.declare_in(self.scope, local, VarKind::Import, 0);
                }
            }
            NodeKind::ExportDecl { declaration } => self.stmt(declaration),
            NodeKind::ExportDefault { declaration } => match p.kind(declaration) {
                NodeKind::FunctionDecl(_) | NodeKind::ClassDecl { name: Some(_), .. } => {
                    self.stmt(declaration);
                }
                NodeKind::ClassDecl { name: None, .. } => {
                    let end = p.span(declaration).end;
                    self.declare_in(self.scope, atoms::STAR_DEFAULT, VarKind::Const, end);
                    self.stmt(declaration);
                }
                _ => {
                    let end = p.span(node).end;
                    self.declare_in(self.scope, atoms::STAR_DEFAULT, VarKind::Const, end);
                    self.expr(declaration);
                }
            },
            NodeKind::ExportNamed { .. } | NodeKind::ExportAll { .. } => {}
            _ => self.expr(node),
        }
    }

    /// Allocates a synthetic function unit (default ctor, field initializer, static block).
    fn alloc_synth(
        &mut self,
        synth: SynthUnit,
        flags: FunctionFlags,
        is_field_init: bool,
    ) -> u32 {
        let unit = self.a.funcs.len() as u32;
        self.a.funcs.push(FuncInfo {
            outer_scope: NONE,
            scope: NONE,
            body_scope: NONE,
            flags,
            has_eval: false,
            arguments: NONE,
            this_var: NONE,
            new_target_var: NONE,
            callee_var: NONE,
            name_var: NONE,
            parent: self.func,
            is_field_init,
            synth: Some(synth),
            decls: TopDecls::default(),
        });
        unit
    }

    fn private_reference(&mut self, node: NodeId, name: Atom) {
        self.private_refs.push(PrivateRef {
            node: node.index() as u32,
            scope: self.scope,
            name,
        });
    }

    /// Analyses a class declaration or expression (ECMA-262 15.7.14).
    fn class_def(
        &mut self,
        node: NodeId,
        name: Option<NodeId>,
        superclass: Option<NodeId>,
        body: NodeId,
        is_decl: bool,
    ) {
        if !self.enter() {
            return;
        }
        let p = self.p;
        // 1. Outer mutable lexical binding for ClassDecl.
        if is_decl
            && let Some(name_node) = name
            && let NodeKind::BindingIdent(atom) = p.kind(name_node)
        {
            if self.a.scopes[self.scope as usize].kind == ScopeKind::Global {
                let decls = self.top_decls();
                if !decls.lexical.iter().any(|(n, _)| *n == atom) {
                    decls.lexical.push((atom, false));
                }
                self.a.res[name_node.index()] = Res::Global;
            } else {
                let var = self.declare_in(self.scope, atom, VarKind::Let, p.span(node).end);
                self.a.res[name_node.index()] = Res::Var {
                    id: var,
                    check: false,
                };
            }
        }

        // All of a class (heritage + body) is strict mode.
        let saved_strict = self.strict;
        self.strict = true;

        // 2. Inner immutable classScope for the class's own name (both decls and named exprs).
        let (class_scope, inner_var) = if let Some(name_node) = name
            && let NodeKind::BindingIdent(atom) = p.kind(name_node)
        {
            let scope = self.push_scope(ScopeKind::Class);
            // Uninitialized until step 30 (after heritage & computed keys).
            let var = self.declare_in(scope, atom, VarKind::Const, p.span(body).end);
            (scope, var)
        } else {
            (NONE, NONE)
        };

        // 3. Heritage is evaluated inside classScope, outside classPrivateScope.
        if let Some(sc) = superclass {
            self.expr(sc);
        }

        // 4. Collect declared private names in ClassBody and enter ClassPrivate scope.
        let members = match p.kind(body) {
            NodeKind::ClassBody { members } => p.list(members).to_vec(),
            _ => Vec::new(),
        };
        let mut private_decls: Vec<(Atom, u8)> = Vec::new();
        let mut has_constructor = false;
        for &member in &members {
            match p.kind(member) {
                NodeKind::ClassMethod {
                    key,
                    kind,
                    computed,
                    ..
                } => {
                    if kind == MethodKind::Constructor {
                        has_constructor = true;
                    }
                    if !computed && let NodeKind::PrivateName(atom) = p.kind(key) {
                        let pk = match kind {
                            MethodKind::Method => PRIV_METHOD as u8,
                            MethodKind::Get | MethodKind::Set => PRIV_ACCESSOR as u8,
                            MethodKind::Constructor => PRIV_METHOD as u8,
                        };
                        if !private_decls.iter().any(|(a, _)| *a == atom) {
                            private_decls.push((atom, pk));
                        }
                    }
                }
                NodeKind::ClassField { key, computed, .. } => {
                    if !computed
                        && let NodeKind::PrivateName(atom) = p.kind(key)
                        && !private_decls.iter().any(|(a, _)| *a == atom)
                    {
                        private_decls.push((atom, PRIV_FIELD as u8));
                    }
                }
                _ => {}
            }
        }
        let private_scope = if !private_decls.is_empty() {
            let scope = self.push_scope(ScopeKind::ClassPrivate);
            for (atom, pk) in private_decls {
                let var = self.declare_in(scope, atom, VarKind::Private, 0);
                self.a.vars[var as usize].priv_kind = pk;
                self.a.vars[var as usize].captured = true;
            }
            scope
        } else {
            NONE
        };
        self.a
            .class_scopes
            .insert(node.index() as u32, (class_scope, inner_var, private_scope));

        // 5. Synthesise default constructor unit if none is explicit.
        if !has_constructor {
            let mut flags =
                FunctionFlags::STRICT | FunctionFlags::METHOD | FunctionFlags::CLASS_CONSTRUCTOR;
            let synth = if superclass.is_some() {
                flags.insert(FunctionFlags::DERIVED_CONSTRUCTOR);
                SynthUnit::DefaultDerivedCtor { class_node: node }
            } else {
                SynthUnit::DefaultBaseCtor { class_node: node }
            };
            let unit = self.alloc_synth(synth, flags, false);
            self.a.node_unit.insert(node.index() as u32, unit);
        }

        // 6. Walk class members in source order.
        for member in members {
            match p.kind(member) {
                NodeKind::ClassMethod {
                    key,
                    value,
                    computed,
                    ..
                } => {
                    if computed {
                        self.expr(key);
                    } else if let NodeKind::PrivateName(atom) = p.kind(key) {
                        self.private_reference(member, atom);
                    }
                    if let NodeKind::Function(id) = p.kind(value) {
                        self.function(id, false);
                    }
                }
                NodeKind::ClassField {
                    key,
                    value,
                    computed,
                    ..
                } => {
                    if computed {
                        self.expr(key);
                    } else if let NodeKind::PrivateName(atom) = p.kind(key) {
                        self.private_reference(member, atom);
                    }
                    if let Some(init_expr) = value {
                        let flags = FunctionFlags::STRICT | FunctionFlags::METHOD;
                        let synth = SynthUnit::FieldInit {
                            expr: init_expr,
                            computed,
                            key,
                        };
                        let unit = self.alloc_synth(synth, flags, true);
                        self.a.node_unit.insert(member.index() as u32, unit);
                        let saved = (self.scope, self.func, self.strict);
                        self.func = unit;
                        self.strict = true;
                        let scope = self.push_scope(ScopeKind::Function);
                        self.a.funcs[unit as usize].outer_scope = scope;
                        self.a.funcs[unit as usize].scope = scope;
                        self.expr(init_expr);
                        (self.scope, self.func, self.strict) = saved;
                    }
                }
                NodeKind::StaticBlock { body: block_body } => {
                    let flags = FunctionFlags::STRICT | FunctionFlags::METHOD;
                    let synth = SynthUnit::StaticBlock { body: block_body };
                    let unit = self.alloc_synth(synth, flags, true);
                    self.a.node_unit.insert(member.index() as u32, unit);
                    let saved = (self.scope, self.func, self.strict);
                    self.func = unit;
                    self.strict = true;
                    let scope = self.push_scope(ScopeKind::Function);
                    self.a.funcs[unit as usize].outer_scope = scope;
                    self.a.funcs[unit as usize].scope = scope;
                    for &stmt in p.list(block_body) {
                        self.stmt(stmt);
                    }
                    self.finish_function_annex(unit);
                    (self.scope, self.func, self.strict) = saved;
                }
                _ => {}
            }
        }

        if private_scope != NONE {
            self.pop_scope();
        }
        if class_scope != NONE {
            self.pop_scope();
        }
        self.strict = saved_strict;
    }

    /// Every variable of `scope` and of the scopes around it must be
    /// reachable by name at run time.
    fn force_env_from(&mut self, mut scope: u32) {
        while scope != NONE {
            let data = &mut self.a.scopes[scope as usize];
            if data.force_env {
                break;
            }
            data.force_env = true;
            scope = data.parent;
        }
    }

    // ----- expressions -----

    /// An assignment target: a pattern, or an expression.
    fn target(&mut self, node: NodeId) {
        match self.p.kind(node) {
            NodeKind::ArrayPattern { .. }
            | NodeKind::ObjectPattern { .. }
            | NodeKind::WithDefault { .. }
            | NodeKind::Rest { .. }
            | NodeKind::Elision => self.binding(node, None, 0),
            _ => self.expr(node),
        }
    }

    fn expr(&mut self, node: NodeId) {
        if !self.enter() {
            return;
        }
        let p = self.p;
        // Left spines are walked in a loop: `a + b + c + ...` may be
        // hundreds of thousands of nodes deep.
        let mut spine: Vec<NodeId> = Vec::new();
        let mut current = node;
        loop {
            let left = match p.kind(current) {
                NodeKind::Binary { left, .. } | NodeKind::Logical { left, .. } => left,
                NodeKind::Member { object, .. } | NodeKind::PrivateMember { object, .. } => object,
                NodeKind::Index { object, .. } => object,
                NodeKind::Call { callee, .. } => callee,
                NodeKind::TaggedTemplate { tag, .. } => tag,
                _ => break,
            };
            spine.push(current);
            current = left;
        }
        self.leaf(current);
        let mut below = current;
        while let Some(parent) = spine.pop() {
            match p.kind(parent) {
                NodeKind::Binary { right, .. } | NodeKind::Logical { right, .. } => {
                    self.expr(right);
                    self.inherit(parent, right);
                }
                NodeKind::Index { index, .. } => {
                    self.expr(index);
                    self.inherit(parent, index);
                }
                NodeKind::PrivateMember { name, .. } => {
                    self.private_reference(parent, name);
                }
                NodeKind::Call {
                    callee, arguments, ..
                } => {
                    for &argument in p.list(arguments) {
                        self.expr(argument);
                        self.inherit(parent, argument);
                    }
                    let mut called = callee;
                    while let NodeKind::Paren { expr } = p.kind(called) {
                        called = expr;
                    }
                    if let NodeKind::Ident(name) = p.kind(called)
                        && name == atoms::EVAL
                    {
                        self.direct_eval();
                        // The eval code may assign to anything.
                        self.mark_assign(parent);
                    }
                }
                NodeKind::TaggedTemplate { quasi, .. } => {
                    self.expr(quasi);
                    self.inherit(parent, quasi);
                }
                _ => {}
            }
            self.inherit(parent, below);
            below = parent;
        }
    }

    /// A direct eval call stands in the current scope.
    fn direct_eval(&mut self) {
        self.force_env_from(self.scope);
        let func = self.func as usize;
        self.a.funcs[func].has_eval = true;
        if !self.strict {
            // Its `var`s land in the nearest variable scope.
            let target = self.var_scope(self.scope);
            self.a.scopes[target as usize].dynamic = true;
        }
        let owner = self.this_unit();
        let top_is_global =
            owner == 0 && self.a.scopes[self.a.funcs[0].scope as usize].kind == ScopeKind::Global;
        if !top_is_global {
            if owner != self.func {
                // Direct eval inside an arrow: capture `this`, `new.target`, and `callee`.
                self.ensure_this_var(owner);
                self.ensure_new_target_var(owner);
                self.ensure_callee_var(owner);
            } else if owner != 0
                && self.a.funcs[owner as usize]
                    .flags
                    .contains(FunctionFlags::DERIVED_CONSTRUCTOR)
            {
                // Direct eval directly in a derived constructor: `eval("super()")` must
                // mutate the constructor's `this` binding in place.
                self.ensure_this_var(owner);
            }
        }
        self.implicit_arguments_for_eval();
    }

    /// The unit whose `this` the current code sees: the nearest function
    /// that is not an arrow, or the top level.
    fn this_unit(&self) -> u32 {
        let mut unit = self.func;
        while unit != 0
            && self.a.funcs[unit as usize]
                .flags
                .contains(FunctionFlags::ARROW)
        {
            unit = self.a.funcs[unit as usize].parent;
        }
        unit
    }

    fn ensure_this_var(&mut self, owner: u32) -> u32 {
        let existing = self.a.funcs[owner as usize].this_var;
        let var = if existing != NONE {
            existing
        } else {
            let scope = self.a.funcs[owner as usize].scope;
            let var = self.declare_in(scope, atoms::THIS, VarKind::This, 0);
            self.a.funcs[owner as usize].this_var = var;
            var
        };
        self.a.vars[var as usize].captured = true;
        var
    }

    fn ensure_new_target_var(&mut self, owner: u32) -> u32 {
        let existing = self.a.funcs[owner as usize].new_target_var;
        let var = if existing != NONE {
            existing
        } else {
            let scope = self.a.funcs[owner as usize].scope;
            let var = self.declare_in(scope, atoms::NEW, VarKind::NewTarget, 0);
            self.a.funcs[owner as usize].new_target_var = var;
            var
        };
        self.a.vars[var as usize].captured = true;
        var
    }

    fn ensure_callee_var(&mut self, owner: u32) -> u32 {
        let existing = self.a.funcs[owner as usize].callee_var;
        let var = if existing != NONE {
            existing
        } else {
            let scope = self.a.funcs[owner as usize].scope;
            let var = self.declare_in(scope, atoms::SUPER, VarKind::Callee, 0);
            self.a.funcs[owner as usize].callee_var = var;
            var
        };
        self.a.vars[var as usize].captured = true;
        var
    }

    /// Makes `this` (or `new.target`) of the enclosing ordinary function
    /// a captured variable, when the current code is an arrow function.
    /// Returns the variable.
    fn pseudo_reference(&mut self, name: Atom) -> Option<u32> {
        let owner = self.this_unit();
        if owner == self.func {
            return None;
        }
        let top_kind = self.a.scopes[self.a.funcs[owner as usize].scope as usize].kind;
        if owner == 0 && top_kind == ScopeKind::Global {
            // At the top of a script `this` is the global object and
            // `new.target` cannot occur.
            return None;
        }
        let var = if name == atoms::THIS {
            self.ensure_this_var(owner)
        } else {
            self.ensure_new_target_var(owner)
        };
        Some(var)
    }

    /// Records a `super` use: if inside an arrow function, captures `this`,
    /// `callee` (for `[[HomeObject]]` / `GetSuperConstructor`), and `new.target`.
    fn super_reference(&mut self) {
        let owner = self.this_unit();
        if owner == self.func {
            return;
        }
        let top_kind = self.a.scopes[self.a.funcs[owner as usize].scope as usize].kind;
        if owner == 0 && top_kind == ScopeKind::Global {
            return;
        }
        self.ensure_this_var(owner);
        self.ensure_callee_var(owner);
        if owner == 0
            || self.a.funcs[owner as usize]
                .flags
                .contains(FunctionFlags::DERIVED_CONSTRUCTOR)
        {
            self.ensure_new_target_var(owner);
        }
    }

    /// A function with a direct eval must have its `arguments` object at
    /// hand, by name (except in class field initializers and static blocks).
    fn implicit_arguments_for_eval(&mut self) {
        let owner = self.this_unit();
        if owner == 0 || self.a.funcs[owner as usize].is_field_init {
            return;
        }
        self.ensure_arguments(owner);
    }

    /// The implicit `arguments` variable of an ordinary function, made on
    /// first need. `None` when the name is taken by a parameter, a
    /// function or a lexical declaration.
    fn ensure_arguments(&mut self, unit: u32) -> Option<u32> {
        let info = &self.a.funcs[unit as usize];
        if info.arguments != NONE {
            return Some(info.arguments);
        }
        let scope = info.scope;
        if let Some(existing) = self.find_in_scope(scope, atoms::ARGUMENTS) {
            let var = &mut self.a.vars[existing as usize];
            if var.kind == VarKind::Var {
                // `var arguments;` names the arguments object itself.
                var.kind = VarKind::Arguments;
                self.a.funcs[unit as usize].arguments = existing;
                return Some(existing);
            }
            return None;
        }
        let var = self.declare_in(scope, atoms::ARGUMENTS, VarKind::Arguments, 0);
        self.a.funcs[unit as usize].arguments = var;
        Some(var)
    }

    fn leaf(&mut self, node: NodeId) {
        let p = self.p;
        match p.kind(node) {
            NodeKind::Ident(name) => self.reference(node, name),
            NodeKind::This => {
                if let Some(var) = self.pseudo_reference(atoms::THIS) {
                    self.a.res[node.index()] = Res::Var {
                        id: var,
                        check: false,
                    };
                }
            }
            NodeKind::NewTarget => {
                if let Some(var) = self.pseudo_reference(atoms::NEW) {
                    self.a.res[node.index()] = Res::Var {
                        id: var,
                        check: false,
                    };
                }
            }
            NodeKind::Super => {
                self.super_reference();
            }
            NodeKind::ImportMeta
            | NodeKind::Null
            | NodeKind::Bool(_)
            | NodeKind::Number(_)
            | NodeKind::BigInt(_)
            | NodeKind::String(_)
            | NodeKind::RegExp { .. }
            | NodeKind::TemplateElement { .. }
            | NodeKind::Elision
            | NodeKind::Name(_)
            | NodeKind::PrivateName(_) => {}
            NodeKind::Template { parts } => {
                for &part in p.list(parts) {
                    self.expr(part);
                    self.inherit(node, part);
                }
            }
            NodeKind::Array { elements, .. } => {
                for &element in p.list(elements) {
                    self.expr(element);
                    self.inherit(node, element);
                }
            }
            NodeKind::Object { properties, .. } => {
                for &property in p.list(properties) {
                    self.expr(property);
                    self.inherit(node, property);
                }
            }
            NodeKind::Property { key, value, flags } => {
                if flags.computed {
                    self.expr(key);
                    self.inherit(node, key);
                }
                self.expr(value);
                self.inherit(node, value);
            }
            NodeKind::Function(id) => self.function(id, true),
            NodeKind::Arrow(id) => self.function(id, false),
            NodeKind::Class {
                name,
                superclass,
                body,
            } => {
                self.class_def(node, name, superclass, body, false);
                self.mark_assign(node);
            }
            NodeKind::Unary { argument, .. } => {
                self.expr(argument);
                self.inherit(node, argument);
            }
            NodeKind::Update { argument, .. } => {
                self.expr(argument);
                self.mark_assign(node);
            }
            NodeKind::Assign { target, value, .. } => {
                self.target(target);
                self.expr(value);
                self.mark_assign(node);
            }
            NodeKind::Conditional {
                test,
                consequent,
                alternate,
            } => {
                for child in [test, consequent, alternate] {
                    self.expr(child);
                    self.inherit(node, child);
                }
            }
            NodeKind::New { callee, arguments } => {
                self.expr(callee);
                self.inherit(node, callee);
                for &argument in p.list(arguments) {
                    self.expr(argument);
                    self.inherit(node, argument);
                }
            }
            NodeKind::PrivateIn { name, object } => {
                self.private_reference(node, name);
                self.expr(object);
                self.inherit(node, object);
            }
            NodeKind::OptionalChain { expr } | NodeKind::Paren { expr } => {
                self.expr(expr);
                self.inherit(node, expr);
            }
            NodeKind::Sequence { expressions } => {
                for &expression in p.list(expressions) {
                    self.expr(expression);
                    self.inherit(node, expression);
                }
            }
            NodeKind::Spread { argument } | NodeKind::Await { argument } => {
                self.expr(argument);
                self.inherit(node, argument);
            }
            NodeKind::Yield { argument, .. } => {
                if let Some(argument) = argument {
                    self.expr(argument);
                }
                self.mark_assign(node);
            }
            NodeKind::ImportCall { source, options } => {
                self.expr(source);
                if let Some(options) = options {
                    self.expr(options);
                }
            }
            // Patterns reached through assignment targets.
            NodeKind::ArrayPattern { .. }
            | NodeKind::ObjectPattern { .. }
            | NodeKind::WithDefault { .. }
            | NodeKind::Rest { .. } => {
                self.binding(node, None, 0);
                self.mark_assign(node);
            }
            _ => {}
        }
    }

    // ----- resolution -----

    fn resolve_all(&mut self) {
        let refs = std::mem::take(&mut self.refs);
        for r in &refs {
            let res = self.resolve(r);
            self.a.res[r.node as usize] = res;
        }
    }

    fn resolve(&mut self, r: &Reference) -> Res {
        let mut scope = r.scope;
        let mut dynamic = false;
        loop {
            let data = &self.a.scopes[scope as usize];
            let (kind, parent, is_dynamic, func) =
                (data.kind, data.parent, data.dynamic, data.func);
            if kind == ScopeKind::ClassPrivate {
                if parent == NONE {
                    return Res::Dynamic;
                }
                scope = parent;
                continue;
            }
            let mut found = self.find_in_scope(scope, r.name);
            if r.name == atoms::ARGUMENTS
                && kind == ScopeKind::Function
                && !self.a.funcs[func as usize]
                    .flags
                    .contains(FunctionFlags::ARROW)
                && !self.a.funcs[func as usize].is_field_init
                && found.is_none_or(|v| self.a.vars[v as usize].kind == VarKind::Var)
            {
                // Also `var arguments`, which names the arguments object.
                found = self.ensure_arguments(func).or(found);
            }
            if let Some(id) = found {
                if dynamic {
                    // Already forced into its environment; found by name.
                    return Res::Dynamic;
                }
                let var = &mut self.a.vars[id as usize];
                let crosses = func != r.func;
                if crosses {
                    var.captured = true;
                }
                let in_switch = self.a.scopes[scope as usize].in_switch;
                let var = &mut self.a.vars[id as usize];
                let check = var.has_tdz && (crosses || r.pos < var.decl_end || in_switch);
                if check {
                    var.tdz = true;
                }
                return Res::Var { id, check };
            }
            if is_dynamic {
                dynamic = true;
            }
            match kind {
                ScopeKind::Global | ScopeKind::Module => {
                    return if dynamic { Res::Dynamic } else { Res::Global };
                }
                // Outside eval code everything is found by name.
                ScopeKind::EvalTop => return Res::Dynamic,
                _ => {}
            }
            if parent == NONE {
                return Res::Dynamic;
            }
            scope = parent;
        }
    }

    fn resolve_private_all(&mut self) {
        let refs = std::mem::take(&mut self.private_refs);
        for pr in &refs {
            let res = self.resolve_private(pr);
            self.a.private_res.insert(pr.node, res);
        }
    }

    fn resolve_private(&mut self, pr: &PrivateRef) -> PrivateRes {
        let mut scope = pr.scope;
        while scope != NONE {
            let data = &self.a.scopes[scope as usize];
            let (kind, parent) = (data.kind, data.parent);
            if kind == ScopeKind::ClassPrivate
                && let Some(id) = self.find_in_scope(scope, pr.name)
            {
                self.a.vars[id as usize].captured = true;
                return PrivateRes::Var(id);
            }
            if kind == ScopeKind::EvalTop {
                return PrivateRes::Dynamic;
            }
            scope = parent;
        }
        PrivateRes::Dynamic
    }

    // ----- storage -----

    fn assign_storage(&mut self) {
        // Scope ids are in creation order: a parent comes before its
        // children.
        let mut register_vars: Vec<u32> = vec![0; self.a.scopes.len()];
        for scope in 0..self.a.scopes.len() {
            let data = &self.a.scopes[scope];
            let inherited =
                if data.parent != NONE && self.a.scopes[data.parent as usize].func == data.func {
                    register_vars[data.parent as usize]
                } else {
                    0
                };
            let unit = &self.a.funcs[data.func as usize];
            // Mapped `arguments` aliases the parameters: they must live in
            // the environment.
            let mapped = data.kind == ScopeKind::Function
                && unit.arguments != NONE
                && !unit.flags.contains(FunctionFlags::STRICT)
                && unit.flags.contains(FunctionFlags::SIMPLE_PARAMS);
            // Derived constructor with captured `this`: reserve env slot 0 for `this_var`
            // so `BindDerivedThisEnv` / `SuperCall` / `Return` always find it at heap slot 1.
            let derived_this = if data.kind == ScopeKind::Function
                && unit.flags.contains(FunctionFlags::DERIVED_CONSTRUCTOR)
                && unit.this_var != NONE
            {
                unit.this_var
            } else {
                NONE
            };
            let mut force = data.force_env || data.kind == ScopeKind::ClassPrivate;
            let own: u32 = data
                .vars
                .iter()
                .filter(|&&v| !self.a.vars[v as usize].captured)
                .count() as u32;
            if inherited + own > MAX_REGISTER_VARS {
                force = true;
            }
            let vars = data.vars.clone();
            let mut slots = if derived_this != NONE { 1 } else { 0 };
            let mut registers = 0;
            for id in vars {
                if id == derived_this {
                    self.a.vars[id as usize].storage = Storage::Env(0);
                    continue;
                }
                let var = &mut self.a.vars[id as usize];
                let in_env = force || var.captured || (mapped && var.kind == VarKind::Param);
                if in_env {
                    var.storage = Storage::Env(slots);
                    slots += 1;
                } else {
                    var.storage = Storage::Register;
                    registers += 1;
                }
            }
            let data = &mut self.a.scopes[scope];
            data.force_env = force;
            data.env_slots = slots;
            // A `with` scope always has its object environment. A scope a
            // sloppy eval may add variables to needs a record to add them
            // to. The global scope's record is the realm's.
            data.has_env = match data.kind {
                ScopeKind::With | ScopeKind::Module => true,
                ScopeKind::Global => false,
                ScopeKind::ClassPrivate => slots > 0,
                _ => slots > 0 || data.dynamic,
            };
            register_vars[scope] = inherited + registers;
        }
    }
}
