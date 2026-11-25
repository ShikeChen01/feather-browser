//! Experiment behind `DESIGN.md`, "Execution model" and "Values": the same
//! four small programs run three ways, over two representations of a value.
//!
//! ```text
//! cargo run -p feather-js --release --example exec_spike --target-dir target/js
//! node --jitless crates/js/harness/spike/run.mjs      # the same programs on V8's interpreter
//! ```
//!
//! * **tree**: walks the parser's arena directly. Variables are resolved
//!   beforehand into a side table indexed by node, so this is tree walking
//!   at its best, not a walker that looks names up in maps.
//! * **stack**: compiles to byte-coded instructions for a stack machine.
//! * **register**: compiles to 32-bit instructions for a register machine
//!   (opcode and three 8-bit operands, in the manner of Lua 5).
//!
//! Values: **wide** is a 16-byte Rust enum; **boxed** is 8 bytes, a double
//! whose NaN payloads carry the other types (built with `f64::to_bits`, so
//! it needs no `unsafe`). The last column runs the register machine without
//! bounds checks, through the two `unsafe` accessors of this file, to show
//! what safe indexing costs. Everything else is safe Rust.
//!
//! The programs are in `harness/spike/`: a counted loop of integer
//! arithmetic, one of floating-point arithmetic, a loop that calls a small
//! function, and a recursive function. The subset is what they need: `var`,
//! assignment, arithmetic, comparison, `if`, `for`, `while`, `return`, and
//! calls of top-level functions. Neither machine has fused or specialised
//! instructions; both would gain from them.
//!
//! This is a measuring device, not the beginning of the interpreter.

use feather_js::{AssignOp, Atom, BinaryOp, NodeId, NodeKind, Program, UnaryOp, UpdateOp};
use std::collections::HashMap;
use std::time::Instant;

// ----- values -----

/// What the three interpreters need from a value.
trait Val: Copy + PartialEq + std::fmt::Debug {
    const UNDEFINED: Self;
    fn int(i: i32) -> Self;
    fn num(n: f64) -> Self;
    fn boolean(b: bool) -> Self;
    fn as_int(self) -> Option<i32>;
    fn to_num(self) -> f64;
    fn truthy(self) -> bool;
    fn show(self) -> String;

    fn of_literal(n: f64) -> Self {
        let integral = n >= f64::from(i32::MIN) && n <= f64::from(i32::MAX) && n.fract() == 0.0;
        // -0 must stay a double.
        if integral && !(n == 0.0 && n.is_sign_negative()) {
            Self::int(n as i32)
        } else {
            Self::num(n)
        }
    }
}

/// A Rust enum: a tag and a payload, 16 bytes.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Wide {
    Undefined,
    Bool(bool),
    Int(i32),
    Num(f64),
}

const _: () = assert!(std::mem::size_of::<Wide>() == 16);

impl Val for Wide {
    const UNDEFINED: Wide = Wide::Undefined;

    #[inline(always)]
    fn int(i: i32) -> Wide {
        Wide::Int(i)
    }

    #[inline(always)]
    fn num(n: f64) -> Wide {
        Wide::Num(n)
    }

    #[inline(always)]
    fn boolean(b: bool) -> Wide {
        Wide::Bool(b)
    }

    #[inline(always)]
    fn as_int(self) -> Option<i32> {
        match self {
            Wide::Int(i) => Some(i),
            _ => None,
        }
    }

    #[inline(always)]
    fn to_num(self) -> f64 {
        match self {
            Wide::Int(i) => f64::from(i),
            Wide::Num(n) => n,
            Wide::Bool(b) => f64::from(u8::from(b)),
            Wide::Undefined => f64::NAN,
        }
    }

    #[inline(always)]
    fn truthy(self) -> bool {
        match self {
            Wide::Bool(b) => b,
            Wide::Int(i) => i != 0,
            Wide::Num(n) => n != 0.0 && !n.is_nan(),
            Wide::Undefined => false,
        }
    }

    fn show(self) -> String {
        match self {
            Wide::Int(i) => i.to_string(),
            Wide::Num(n) => feather_js::number_to_string(n),
            Wide::Bool(b) => b.to_string(),
            Wide::Undefined => "undefined".to_string(),
        }
    }
}

/// NaN boxing, 8 bytes. A value is the bit pattern of a double unless its
/// top 16 bits are `0xFFF8` or more: those patterns are NaNs no arithmetic
/// produces once every NaN is stored as the canonical `0x7FF8_0000_0000_0000`.
/// The top 16 bits then name the type and the low 32 bits hold an integer, a
/// boolean, or (in the real engine) the index of a heap object.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Boxed(u64);

const _: () = assert!(std::mem::size_of::<Boxed>() == 8);

const TAG_INT: u64 = 0xFFF8 << 48;
const TAG_BOOL: u64 = 0xFFF9 << 48;
const TAG_UNDEFINED: u64 = 0xFFFA << 48;
const CANONICAL_NAN: u64 = 0x7FF8 << 48;

impl Val for Boxed {
    const UNDEFINED: Boxed = Boxed(TAG_UNDEFINED);

    #[inline(always)]
    fn int(i: i32) -> Boxed {
        Boxed(TAG_INT | u64::from(i as u32))
    }

    #[inline(always)]
    fn num(n: f64) -> Boxed {
        Boxed(if n.is_nan() {
            CANONICAL_NAN
        } else {
            n.to_bits()
        })
    }

    #[inline(always)]
    fn boolean(b: bool) -> Boxed {
        Boxed(TAG_BOOL | u64::from(b))
    }

    #[inline(always)]
    fn as_int(self) -> Option<i32> {
        if self.0 >> 48 == TAG_INT >> 48 {
            Some(self.0 as u32 as i32)
        } else {
            None
        }
    }

    #[inline(always)]
    fn to_num(self) -> f64 {
        if self.0 < TAG_INT {
            f64::from_bits(self.0)
        } else if self.0 >> 48 == TAG_INT >> 48 {
            f64::from(self.0 as u32 as i32)
        } else if self.0 >> 48 == TAG_BOOL >> 48 {
            (self.0 & 1) as f64
        } else {
            f64::NAN
        }
    }

    #[inline(always)]
    fn truthy(self) -> bool {
        if self.0 < TAG_INT {
            let n = f64::from_bits(self.0);
            n != 0.0 && !n.is_nan()
        } else {
            self.0 >> 48 != TAG_UNDEFINED >> 48 && self.0 as u32 != 0
        }
    }

    fn show(self) -> String {
        if self.0 < TAG_INT {
            feather_js::number_to_string(f64::from_bits(self.0))
        } else if let Some(i) = self.as_int() {
            i.to_string()
        } else if self.0 >> 48 == TAG_BOOL >> 48 {
            (self.0 & 1 == 1).to_string()
        } else {
            "undefined".to_string()
        }
    }
}

// ----- arithmetic, shared by the three interpreters -----

#[inline(always)]
fn add<V: Val>(a: V, b: V) -> V {
    if let (Some(x), Some(y)) = (a.as_int(), b.as_int())
        && let Some(z) = x.checked_add(y)
    {
        return V::int(z);
    }
    V::num(a.to_num() + b.to_num())
}

#[inline(always)]
fn sub<V: Val>(a: V, b: V) -> V {
    if let (Some(x), Some(y)) = (a.as_int(), b.as_int())
        && let Some(z) = x.checked_sub(y)
    {
        return V::int(z);
    }
    V::num(a.to_num() - b.to_num())
}

#[inline(always)]
fn mul<V: Val>(a: V, b: V) -> V {
    if let (Some(x), Some(y)) = (a.as_int(), b.as_int())
        && let Some(z) = x.checked_mul(y)
        && (z != 0 || (x >= 0 && y >= 0))
    {
        return V::int(z);
    }
    V::num(a.to_num() * b.to_num())
}

#[inline(always)]
fn rem<V: Val>(a: V, b: V) -> V {
    if let (Some(x), Some(y)) = (a.as_int(), b.as_int())
        && x >= 0
        && y > 0
    {
        return V::int(x % y);
    }
    V::num(a.to_num() % b.to_num())
}

#[inline(always)]
fn compare<V: Val>(op: BinaryOp, a: V, b: V) -> V {
    if let (Some(x), Some(y)) = (a.as_int(), b.as_int()) {
        return V::boolean(match op {
            BinaryOp::Lt => x < y,
            BinaryOp::LtEq => x <= y,
            BinaryOp::Gt => x > y,
            BinaryOp::GtEq => x >= y,
            BinaryOp::StrictEq => x == y,
            _ => x != y,
        });
    }
    let (x, y) = (a.to_num(), b.to_num());
    V::boolean(match op {
        BinaryOp::Lt => x < y,
        BinaryOp::LtEq => x <= y,
        BinaryOp::Gt => x > y,
        BinaryOp::GtEq => x >= y,
        BinaryOp::StrictEq => x == y,
        _ => x != y,
    })
}

#[inline(always)]
fn binary<V: Val>(op: BinaryOp, a: V, b: V) -> V {
    match op {
        BinaryOp::Add => add(a, b),
        BinaryOp::Sub => sub(a, b),
        BinaryOp::Mul => mul(a, b),
        BinaryOp::Rem => rem(a, b),
        _ => compare(op, a, b),
    }
}

#[inline(always)]
fn negate<V: Val>(a: V) -> V {
    match a.as_int() {
        Some(x) if x != 0 && x != i32::MIN => V::int(-x),
        _ => V::num(-a.to_num()),
    }
}

fn supported(op: BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::Add
            | BinaryOp::Sub
            | BinaryOp::Mul
            | BinaryOp::Rem
            | BinaryOp::Lt
            | BinaryOp::LtEq
            | BinaryOp::Gt
            | BinaryOp::GtEq
            | BinaryOp::StrictEq
            | BinaryOp::StrictNotEq
    )
}

// ----- binding resolution, shared by the three -----

const NONE: u32 = u32::MAX;

struct Func {
    params: u32,
    /// Parameters and `var`s.
    slots: u32,
    body: Vec<NodeId>,
}

/// Where each identifier lives: a side table over the node arena.
struct Resolved {
    funcs: Vec<Func>,
    main: usize,
    /// For `Ident` and `BindingIdent` nodes: the slot in the frame.
    slot_of: Vec<u32>,
    /// For `Call` nodes: the index of the function called.
    callee_of: Vec<u32>,
}

struct Resolver<'a> {
    p: &'a Program,
    by_name: HashMap<Atom, u32>,
    scope: HashMap<Atom, u32>,
    slot_of: Vec<u32>,
    callee_of: Vec<u32>,
}

impl Resolver<'_> {
    fn declare(&mut self, name: Atom) -> u32 {
        let next = self.scope.len() as u32;
        *self.scope.entry(name).or_insert(next)
    }

    fn visit_all(&mut self, ids: &[NodeId]) -> Result<(), String> {
        ids.iter().try_for_each(|&id| self.visit(id))
    }

    fn visit_opt(&mut self, id: Option<NodeId>) -> Result<(), String> {
        id.map_or(Ok(()), |id| self.visit(id))
    }

    fn visit(&mut self, id: NodeId) -> Result<(), String> {
        let p = self.p;
        match p.kind(id) {
            NodeKind::Number(_) | NodeKind::Empty => Ok(()),
            NodeKind::Ident(name) => match self.scope.get(&name) {
                Some(&slot) => {
                    self.slot_of[id.index()] = slot;
                    Ok(())
                }
                None => Err(format!("'{}' is not a local variable", p.text(name))),
            },
            NodeKind::BindingIdent(name) => {
                self.slot_of[id.index()] = self.declare(name);
                Ok(())
            }
            NodeKind::Paren { expr } | NodeKind::ExprStmt { expr, .. } => self.visit(expr),
            NodeKind::Binary { op, left, right } if supported(op) => {
                self.visit(left)?;
                self.visit(right)
            }
            NodeKind::Unary {
                op: UnaryOp::Minus,
                argument,
            }
            | NodeKind::Update { argument, .. } => self.visit(argument),
            NodeKind::Assign {
                op: AssignOp::Assign | AssignOp::Add | AssignOp::Sub,
                target,
                value,
            } => {
                self.visit(target)?;
                self.visit(value)
            }
            NodeKind::Call {
                callee, arguments, ..
            } => {
                let NodeKind::Ident(name) = p.kind(callee) else {
                    return Err("only calls of named functions".to_string());
                };
                let Some(&func) = self.by_name.get(&name) else {
                    return Err(format!("'{}' is not a function", p.text(name)));
                };
                self.callee_of[id.index()] = func;
                self.visit_all(p.list(arguments))
            }
            NodeKind::VarDecl { declarations, .. } => self.visit_all(p.list(declarations)),
            NodeKind::Declarator { target, init } => {
                self.visit(target)?;
                self.visit_opt(init)
            }
            NodeKind::Return { argument } => self.visit_opt(argument),
            NodeKind::If {
                test,
                consequent,
                alternate,
            } => {
                self.visit(test)?;
                self.visit(consequent)?;
                self.visit_opt(alternate)
            }
            NodeKind::Block { body } => self.visit_all(p.list(body)),
            NodeKind::For { head, body } => {
                self.visit(head)?;
                self.visit(body)
            }
            NodeKind::ForHead { init, test, update } => {
                self.visit_opt(init)?;
                self.visit_opt(test)?;
                self.visit_opt(update)
            }
            NodeKind::While { test, body } => {
                self.visit(test)?;
                self.visit(body)
            }
            other => Err(format!("not in the subset of this experiment: {other:?}")),
        }
    }
}

fn resolve(p: &Program) -> Result<Resolved, String> {
    let mut resolver = Resolver {
        p,
        by_name: HashMap::new(),
        scope: HashMap::new(),
        slot_of: vec![NONE; p.node_count()],
        callee_of: vec![NONE; p.node_count()],
    };
    let mut declared = Vec::new();
    for &stmt in p.body() {
        let NodeKind::FunctionDecl(id) = p.kind(stmt) else {
            return Err("only function declarations at the top level".to_string());
        };
        let data = *p.function(id);
        let name = data.name.ok_or("a function without a name")?;
        resolver.by_name.insert(name, declared.len() as u32);
        declared.push(data);
    }
    let mut funcs = Vec::new();
    for data in &declared {
        resolver.scope.clear();
        resolver.visit_all(p.list(data.params))?;
        let params = resolver.scope.len() as u32;
        let NodeKind::FunctionBody { body } = p.kind(data.body) else {
            return Err("a function without a block body".to_string());
        };
        let body = p.list(body).to_vec();
        resolver.visit_all(&body)?;
        funcs.push(Func {
            params,
            slots: resolver.scope.len() as u32,
            body,
        });
    }
    let main = resolver
        .by_name
        .iter()
        .find(|(name, _)| p.text(**name) == "main")
        .map(|(_, &index)| index)
        .ok_or("no function named main")?;
    Ok(Resolved {
        funcs,
        main: main as usize,
        slot_of: resolver.slot_of,
        callee_of: resolver.callee_of,
    })
}

// ----- 1. tree walking -----

enum Flow<V> {
    Next,
    Return(V),
}

struct Walker<'a, V> {
    p: &'a Program,
    r: &'a Resolved,
    stack: Vec<V>,
    base: usize,
}

impl<V: Val> Walker<'_, V> {
    #[inline(always)]
    fn local(&mut self, id: NodeId) -> &mut V {
        let slot = self.r.slot_of[id.index()] as usize;
        &mut self.stack[self.base + slot]
    }

    fn expr(&mut self, id: NodeId) -> V {
        let p = self.p;
        match p.kind(id) {
            NodeKind::Number(n) => V::of_literal(n),
            NodeKind::Ident(_) => *self.local(id),
            NodeKind::Paren { expr } => self.expr(expr),
            NodeKind::Binary { op, left, right } => {
                let a = self.expr(left);
                let b = self.expr(right);
                binary(op, a, b)
            }
            NodeKind::Unary { argument, .. } => negate(self.expr(argument)),
            NodeKind::Assign { op, target, value } => {
                let v = self.expr(value);
                let slot = self.local(target);
                *slot = match op {
                    AssignOp::Add => add(*slot, v),
                    AssignOp::Sub => sub(*slot, v),
                    _ => v,
                };
                *slot
            }
            NodeKind::Update {
                op,
                prefix,
                argument,
            } => {
                let slot = self.local(argument);
                let old = *slot;
                *slot = match op {
                    UpdateOp::Increment => add(old, V::int(1)),
                    UpdateOp::Decrement => sub(old, V::int(1)),
                };
                if prefix { *slot } else { old }
            }
            NodeKind::Call { arguments, .. } => {
                let r = self.r;
                let func = &r.funcs[r.callee_of[id.index()] as usize];
                let new_base = self.stack.len();
                for &argument in p.list(arguments) {
                    let v = self.expr(argument);
                    self.stack.push(v);
                }
                self.stack
                    .resize(new_base + func.slots as usize, V::UNDEFINED);
                let saved = std::mem::replace(&mut self.base, new_base);
                let result = match self.block(&func.body) {
                    Flow::Return(v) => v,
                    Flow::Next => V::UNDEFINED,
                };
                self.base = saved;
                self.stack.truncate(new_base);
                result
            }
            _ => V::UNDEFINED,
        }
    }

    fn block(&mut self, body: &[NodeId]) -> Flow<V> {
        for &stmt in body {
            if let Flow::Return(v) = self.stmt(stmt) {
                return Flow::Return(v);
            }
        }
        Flow::Next
    }

    fn stmt(&mut self, id: NodeId) -> Flow<V> {
        let p = self.p;
        match p.kind(id) {
            NodeKind::ExprStmt { expr, .. } => {
                self.expr(expr);
            }
            NodeKind::VarDecl { declarations, .. } => {
                for &declarator in p.list(declarations) {
                    if let NodeKind::Declarator {
                        target,
                        init: Some(init),
                    } = p.kind(declarator)
                    {
                        let v = self.expr(init);
                        *self.local(target) = v;
                    }
                }
            }
            NodeKind::Return { argument } => {
                return Flow::Return(argument.map_or(V::UNDEFINED, |a| self.expr(a)));
            }
            NodeKind::If {
                test,
                consequent,
                alternate,
            } => {
                if self.expr(test).truthy() {
                    return self.stmt(consequent);
                } else if let Some(alternate) = alternate {
                    return self.stmt(alternate);
                }
            }
            NodeKind::Block { body } => return self.block(p.list(body)),
            NodeKind::For { head, body } => {
                let NodeKind::ForHead { init, test, update } = p.kind(head) else {
                    return Flow::Next;
                };
                if let Some(init) = init {
                    if matches!(p.kind(init), NodeKind::VarDecl { .. }) {
                        self.stmt(init);
                    } else {
                        self.expr(init);
                    }
                }
                while test.is_none_or(|test| self.expr(test).truthy()) {
                    if let Flow::Return(v) = self.stmt(body) {
                        return Flow::Return(v);
                    }
                    if let Some(update) = update {
                        self.expr(update);
                    }
                }
            }
            NodeKind::While { test, body } => {
                while self.expr(test).truthy() {
                    if let Flow::Return(v) = self.stmt(body) {
                        return Flow::Return(v);
                    }
                }
            }
            _ => {}
        }
        Flow::Next
    }
}

fn run_tree<V: Val>(p: &Program, r: &Resolved) -> V {
    let main = &r.funcs[r.main];
    let mut walker = Walker {
        p,
        r,
        stack: vec![V::UNDEFINED; main.slots as usize],
        base: 0,
    };
    match walker.block(&main.body) {
        Flow::Return(v) => v,
        Flow::Next => V::UNDEFINED,
    }
}

// ----- 2. stack machine: one-byte opcodes, operands inline -----

mod sop {
    pub const PUSH_INT: u8 = 0; // i32
    pub const PUSH_CONST: u8 = 1; // u16
    pub const GET: u8 = 2; // u8 slot
    pub const SET: u8 = 3; // u8 slot; pops
    pub const DUP: u8 = 4;
    pub const POP: u8 = 5;
    pub const ADD: u8 = 6;
    pub const SUB: u8 = 7;
    pub const MUL: u8 = 8;
    pub const REM: u8 = 9;
    pub const LT: u8 = 10;
    pub const LE: u8 = 11;
    pub const GT: u8 = 12;
    pub const GE: u8 = 13;
    pub const EQ: u8 = 14;
    pub const NE: u8 = 15;
    pub const NEG: u8 = 16;
    pub const JUMP: u8 = 17; // u32 target
    pub const JUMP_IF_FALSE: u8 = 18; // u32 target; pops
    pub const CALL: u8 = 19; // u16 function, u8 argument count
    pub const RETURN: u8 = 20;
    pub const RETURN_UNDEFINED: u8 = 21;
}

fn stack_op(op: BinaryOp) -> u8 {
    match op {
        BinaryOp::Add => sop::ADD,
        BinaryOp::Sub => sop::SUB,
        BinaryOp::Mul => sop::MUL,
        BinaryOp::Rem => sop::REM,
        BinaryOp::Lt => sop::LT,
        BinaryOp::LtEq => sop::LE,
        BinaryOp::Gt => sop::GT,
        BinaryOp::GtEq => sop::GE,
        BinaryOp::StrictEq => sop::EQ,
        _ => sop::NE,
    }
}

struct StackCode<V> {
    code: Vec<u8>,
    consts: Vec<V>,
    entry: Vec<u32>,
    slots: Vec<u32>,
}

struct StackCompiler<'a, V> {
    p: &'a Program,
    r: &'a Resolved,
    out: StackCode<V>,
}

impl<V: Val> StackCompiler<'_, V> {
    fn slot(&self, id: NodeId) -> u8 {
        self.r.slot_of[id.index()] as u8
    }

    fn emit_jump(&mut self, op: u8) -> usize {
        self.out.code.push(op);
        self.out.code.extend_from_slice(&[0; 4]);
        self.out.code.len() - 4
    }

    fn patch(&mut self, at: usize, target: usize) {
        self.out.code[at..at + 4].copy_from_slice(&(target as u32).to_le_bytes());
    }

    fn jump_to(&mut self, op: u8, target: usize) {
        let at = self.emit_jump(op);
        self.patch(at, target);
    }

    /// Leaves the value of the expression on the stack.
    fn expr(&mut self, id: NodeId) {
        let p = self.p;
        match p.kind(id) {
            NodeKind::Number(n) => match V::of_literal(n).as_int() {
                Some(i) => {
                    self.out.code.push(sop::PUSH_INT);
                    self.out.code.extend_from_slice(&i.to_le_bytes());
                }
                None => {
                    let index = self.out.consts.len() as u16;
                    self.out.consts.push(V::num(n));
                    self.out.code.push(sop::PUSH_CONST);
                    self.out.code.extend_from_slice(&index.to_le_bytes());
                }
            },
            NodeKind::Ident(_) => self.out.code.extend_from_slice(&[sop::GET, self.slot(id)]),
            NodeKind::Paren { expr } => self.expr(expr),
            NodeKind::Binary { op, left, right } => {
                self.expr(left);
                self.expr(right);
                self.out.code.push(stack_op(op));
            }
            NodeKind::Unary { argument, .. } => {
                self.expr(argument);
                self.out.code.push(sop::NEG);
            }
            NodeKind::Assign { .. } | NodeKind::Update { prefix: true, .. } => {
                self.effect(id);
                let (NodeKind::Assign { target: place, .. }
                | NodeKind::Update {
                    argument: place, ..
                }) = p.kind(id)
                else {
                    return;
                };
                let slot = self.slot(place);
                self.out.code.extend_from_slice(&[sop::GET, slot]);
            }
            NodeKind::Update { argument, .. } => {
                // Postfix: the old value stays on the stack.
                let slot = self.slot(argument);
                self.out.code.extend_from_slice(&[sop::GET, slot]);
                self.effect(id);
            }
            NodeKind::Call { arguments, .. } => {
                let arguments = p.list(arguments);
                for &argument in arguments {
                    self.expr(argument);
                }
                let func = self.r.callee_of[id.index()] as u16;
                self.out.code.push(sop::CALL);
                self.out.code.extend_from_slice(&func.to_le_bytes());
                self.out.code.push(arguments.len() as u8);
            }
            _ => {}
        }
    }

    /// Compiles an expression whose value is not used.
    fn effect(&mut self, id: NodeId) {
        match self.p.kind(id) {
            NodeKind::Assign { op, target, value } => {
                let slot = self.slot(target);
                if op != AssignOp::Assign {
                    self.out.code.extend_from_slice(&[sop::GET, slot]);
                }
                self.expr(value);
                match op {
                    AssignOp::Add => self.out.code.push(sop::ADD),
                    AssignOp::Sub => self.out.code.push(sop::SUB),
                    _ => {}
                }
                self.out.code.extend_from_slice(&[sop::SET, slot]);
            }
            NodeKind::Update { op, argument, .. } => {
                let slot = self.slot(argument);
                self.out.code.extend_from_slice(&[sop::GET, slot]);
                self.out.code.push(sop::PUSH_INT);
                self.out.code.extend_from_slice(&1i32.to_le_bytes());
                self.out.code.push(match op {
                    UpdateOp::Increment => sop::ADD,
                    UpdateOp::Decrement => sop::SUB,
                });
                self.out.code.extend_from_slice(&[sop::SET, slot]);
            }
            _ => {
                self.expr(id);
                self.out.code.push(sop::POP);
            }
        }
    }

    fn stmt(&mut self, id: NodeId) {
        let p = self.p;
        match p.kind(id) {
            NodeKind::ExprStmt { expr, .. } => self.effect(expr),
            NodeKind::VarDecl { declarations, .. } => {
                for &declarator in p.list(declarations) {
                    if let NodeKind::Declarator {
                        target,
                        init: Some(init),
                    } = p.kind(declarator)
                    {
                        self.expr(init);
                        let slot = self.slot(target);
                        self.out.code.extend_from_slice(&[sop::SET, slot]);
                    }
                }
            }
            NodeKind::Return { argument } => match argument {
                Some(argument) => {
                    self.expr(argument);
                    self.out.code.push(sop::RETURN);
                }
                None => self.out.code.push(sop::RETURN_UNDEFINED),
            },
            NodeKind::If {
                test,
                consequent,
                alternate,
            } => {
                self.expr(test);
                let to_else = self.emit_jump(sop::JUMP_IF_FALSE);
                self.stmt(consequent);
                match alternate {
                    Some(alternate) => {
                        let to_end = self.emit_jump(sop::JUMP);
                        self.patch(to_else, self.out.code.len());
                        self.stmt(alternate);
                        self.patch(to_end, self.out.code.len());
                    }
                    None => self.patch(to_else, self.out.code.len()),
                }
            }
            NodeKind::Block { body } => {
                for &stmt in p.list(body) {
                    self.stmt(stmt);
                }
            }
            NodeKind::For { head, body } => {
                let NodeKind::ForHead { init, test, update } = p.kind(head) else {
                    return;
                };
                if let Some(init) = init {
                    if matches!(p.kind(init), NodeKind::VarDecl { .. }) {
                        self.stmt(init);
                    } else {
                        self.effect(init);
                    }
                }
                let top = self.out.code.len();
                let exit = test.map(|test| {
                    self.expr(test);
                    self.emit_jump(sop::JUMP_IF_FALSE)
                });
                self.stmt(body);
                if let Some(update) = update {
                    self.effect(update);
                }
                self.jump_to(sop::JUMP, top);
                if let Some(exit) = exit {
                    self.patch(exit, self.out.code.len());
                }
            }
            NodeKind::While { test, body } => {
                let top = self.out.code.len();
                self.expr(test);
                let exit = self.emit_jump(sop::JUMP_IF_FALSE);
                self.stmt(body);
                self.jump_to(sop::JUMP, top);
                self.patch(exit, self.out.code.len());
            }
            _ => {}
        }
    }
}

fn compile_stack<V: Val>(p: &Program, r: &Resolved) -> StackCode<V> {
    let mut compiler = StackCompiler {
        p,
        r,
        out: StackCode {
            code: Vec::new(),
            consts: Vec::new(),
            entry: Vec::new(),
            slots: Vec::new(),
        },
    };
    for func in &r.funcs {
        compiler.out.entry.push(compiler.out.code.len() as u32);
        compiler.out.slots.push(func.slots);
        for &stmt in &func.body {
            compiler.stmt(stmt);
        }
        compiler.out.code.push(sop::RETURN_UNDEFINED);
    }
    compiler.out
}

/// Operand-stack depth kept free above a frame's variables. The programs
/// measured here need five; a real compiler would record each function's
/// greatest depth instead.
const STACK_HEADROOM: usize = 256;

/// Returns the result and the number of instructions executed.
///
/// The stack is a vector sized ahead of use and indexed by an explicit stack
/// pointer, which is faster than pushing to and popping from a `Vec`.
fn run_stack<V: Val>(c: &StackCode<V>, main: usize) -> (V, u64) {
    let code = &c.code[..];
    let mut frames: Vec<(usize, usize)> = Vec::new();
    let mut base = 0usize;
    let mut sp = c.slots[main] as usize;
    let mut stack: Vec<V> = vec![V::UNDEFINED; 4096.max(sp + STACK_HEADROOM)];
    let mut pc = c.entry[main] as usize;
    let mut executed = 0u64;
    let word = |at: usize| u32::from_le_bytes([code[at], code[at + 1], code[at + 2], code[at + 3]]);
    macro_rules! push {
        ($value:expr) => {{
            stack[sp] = $value;
            sp += 1;
        }};
    }
    macro_rules! arith {
        ($f:expr) => {{
            sp -= 1;
            stack[sp - 1] = $f(stack[sp - 1], stack[sp]);
            pc += 1;
        }};
    }
    loop {
        executed += 1;
        match code[pc] {
            sop::PUSH_INT => {
                push!(V::int(word(pc + 1) as i32));
                pc += 5;
            }
            sop::PUSH_CONST => {
                let index = u16::from_le_bytes([code[pc + 1], code[pc + 2]]);
                push!(c.consts[index as usize]);
                pc += 3;
            }
            sop::GET => {
                push!(stack[base + code[pc + 1] as usize]);
                pc += 2;
            }
            sop::SET => {
                sp -= 1;
                stack[base + code[pc + 1] as usize] = stack[sp];
                pc += 2;
            }
            sop::DUP => {
                push!(stack[sp - 1]);
                pc += 1;
            }
            sop::POP => {
                sp -= 1;
                pc += 1;
            }
            sop::ADD => arith!(add),
            sop::SUB => arith!(sub),
            sop::MUL => arith!(mul),
            sop::REM => arith!(rem),
            sop::LT => arith!(|a, b| compare(BinaryOp::Lt, a, b)),
            sop::LE => arith!(|a, b| compare(BinaryOp::LtEq, a, b)),
            sop::GT => arith!(|a, b| compare(BinaryOp::Gt, a, b)),
            sop::GE => arith!(|a, b| compare(BinaryOp::GtEq, a, b)),
            sop::EQ => arith!(|a, b| compare(BinaryOp::StrictEq, a, b)),
            sop::NE => arith!(|a, b| compare(BinaryOp::StrictNotEq, a, b)),
            sop::NEG => {
                stack[sp - 1] = negate(stack[sp - 1]);
                pc += 1;
            }
            sop::JUMP => pc = word(pc + 1) as usize,
            sop::JUMP_IF_FALSE => {
                sp -= 1;
                pc = if stack[sp].truthy() {
                    pc + 5
                } else {
                    word(pc + 1) as usize
                };
            }
            sop::CALL => {
                let func = u16::from_le_bytes([code[pc + 1], code[pc + 2]]) as usize;
                let argc = code[pc + 3] as usize;
                frames.push((pc + 4, base));
                // The arguments on top of the stack become the first slots.
                base = sp - argc;
                let top = base + c.slots[func] as usize;
                if stack.len() < top + STACK_HEADROOM {
                    stack.resize((top + STACK_HEADROOM) * 2, V::UNDEFINED);
                }
                // Variables that are not parameters start out undefined.
                for slot in &mut stack[sp.min(top)..top] {
                    *slot = V::UNDEFINED;
                }
                sp = top;
                pc = c.entry[func] as usize;
            }
            op => {
                let v = if op == sop::RETURN {
                    stack[sp - 1]
                } else {
                    V::UNDEFINED
                };
                match frames.pop() {
                    Some((return_pc, caller_base)) => {
                        // The result replaces the arguments.
                        stack[base] = v;
                        sp = base + 1;
                        pc = return_pc;
                        base = caller_base;
                    }
                    None => return (v, executed),
                }
            }
        }
    }
}

// ----- 3. register machine: 32-bit instructions, op | a<<8 | b<<16 | c<<24 -----

mod rop {
    pub const LOADI: u32 = 0; // a = signed 16-bit immediate
    pub const LOADK: u32 = 1; // a = consts[bx]
    pub const MOVE: u32 = 2; // a = b
    pub const ADD: u32 = 3; // a = b + c
    pub const SUB: u32 = 4;
    pub const MUL: u32 = 5;
    pub const REM: u32 = 6;
    pub const LT: u32 = 7;
    pub const LE: u32 = 8;
    pub const GT: u32 = 9;
    pub const GE: u32 = 10;
    pub const EQ: u32 = 11;
    pub const NE: u32 = 12;
    pub const NEG: u32 = 13; // a = -b
    pub const JMP: u32 = 14; // pc = 24-bit target
    pub const JMPF: u32 = 15; // if !a: pc = bx
    pub const CALL: u32 = 16; // a.. = arguments, bx = function; result in a
    pub const RET: u32 = 17; // return a
    pub const RETU: u32 = 18; // return undefined
}

fn register_op(op: BinaryOp) -> u32 {
    match op {
        BinaryOp::Add => rop::ADD,
        BinaryOp::Sub => rop::SUB,
        BinaryOp::Mul => rop::MUL,
        BinaryOp::Rem => rop::REM,
        BinaryOp::Lt => rop::LT,
        BinaryOp::LtEq => rop::LE,
        BinaryOp::Gt => rop::GT,
        BinaryOp::GtEq => rop::GE,
        BinaryOp::StrictEq => rop::EQ,
        _ => rop::NE,
    }
}

struct RegisterCode<V> {
    code: Vec<u32>,
    consts: Vec<V>,
    entry: Vec<u32>,
    /// Registers each function needs: its variables, then temporaries.
    registers: Vec<u32>,
    params: Vec<u32>,
    locals: Vec<u32>,
}

struct RegisterCompiler<'a, V> {
    p: &'a Program,
    r: &'a Resolved,
    out: RegisterCode<V>,
    /// The next free temporary, and the highest one used.
    next: u32,
    high: u32,
}

impl<V: Val> RegisterCompiler<'_, V> {
    fn slot(&self, id: NodeId) -> u32 {
        self.r.slot_of[id.index()]
    }

    fn temp(&mut self) -> u32 {
        let register = self.next;
        self.next += 1;
        self.high = self.high.max(self.next);
        register
    }

    fn abc(&mut self, op: u32, a: u32, b: u32, c: u32) {
        self.out.code.push(op | a << 8 | b << 16 | c << 24);
    }

    fn abx(&mut self, op: u32, a: u32, bx: u32) -> usize {
        self.out.code.push(op | a << 8 | bx << 16);
        self.out.code.len() - 1
    }

    fn patch(&mut self, at: usize, target: usize) {
        let word = self.out.code[at];
        self.out.code[at] = if word & 0xFF == rop::JMP {
            rop::JMP | (target as u32) << 8
        } else {
            (word & 0xFFFF) | (target as u32) << 16
        };
    }

    /// The register that holds the value of the expression: the variable's
    /// own register for an identifier, a temporary otherwise.
    ///
    /// A production compiler must copy the variable when a later operand may
    /// assign to it (`i + i++`); the programs measured here have no such
    /// expression.
    fn any(&mut self, id: NodeId) -> u32 {
        match self.p.kind(id) {
            NodeKind::Ident(_) => self.slot(id),
            NodeKind::Paren { expr } => self.any(expr),
            _ => {
                let register = self.temp();
                self.to(id, register);
                register
            }
        }
    }

    /// Compiles the expression so that its value ends up in `dst`.
    fn to(&mut self, id: NodeId, dst: u32) {
        let p = self.p;
        let saved = self.next;
        match p.kind(id) {
            NodeKind::Number(n) => match V::of_literal(n).as_int() {
                Some(i) if i16::try_from(i).is_ok() => {
                    self.abx(rop::LOADI, dst, u32::from(i as i16 as u16));
                }
                _ => {
                    let index = self.out.consts.len() as u32;
                    self.out.consts.push(V::of_literal(n));
                    self.abx(rop::LOADK, dst, index);
                }
            },
            NodeKind::Ident(_) => {
                let slot = self.slot(id);
                if slot != dst {
                    self.abc(rop::MOVE, dst, slot, 0);
                }
            }
            NodeKind::Paren { expr } => self.to(expr, dst),
            NodeKind::Binary { op, left, right } => {
                let a = self.any(left);
                let b = self.any(right);
                self.abc(register_op(op), dst, a, b);
            }
            NodeKind::Unary { argument, .. } => {
                let a = self.any(argument);
                self.abc(rop::NEG, dst, a, 0);
            }
            NodeKind::Assign { op, target, value } => {
                let slot = self.slot(target);
                match op {
                    AssignOp::Assign => self.to(value, slot),
                    _ => {
                        let b = self.any(value);
                        let op = if op == AssignOp::Add {
                            rop::ADD
                        } else {
                            rop::SUB
                        };
                        self.abc(op, slot, slot, b);
                    }
                }
                if slot != dst {
                    self.abc(rop::MOVE, dst, slot, 0);
                }
            }
            NodeKind::Update {
                op,
                prefix,
                argument,
            } => {
                let slot = self.slot(argument);
                if !prefix && slot != dst {
                    self.abc(rop::MOVE, dst, slot, 0);
                }
                let one = self.temp();
                self.abx(rop::LOADI, one, 1);
                let op = match op {
                    UpdateOp::Increment => rop::ADD,
                    UpdateOp::Decrement => rop::SUB,
                };
                self.abc(op, slot, slot, one);
                if prefix && slot != dst {
                    self.abc(rop::MOVE, dst, slot, 0);
                }
            }
            NodeKind::Call { arguments, .. } => {
                // Arguments go to consecutive temporaries, which become the
                // first registers of the callee's window; nothing is copied.
                let first = self.next;
                let arguments = p.list(arguments);
                for &argument in arguments {
                    let register = self.temp();
                    self.to(argument, register);
                }
                if arguments.is_empty() {
                    self.temp();
                }
                let func = self.r.callee_of[id.index()];
                self.abx(rop::CALL, first, func);
                if first != dst {
                    self.abc(rop::MOVE, dst, first, 0);
                }
            }
            _ => {}
        }
        self.next = saved;
    }

    /// Compiles an expression whose value is not used.
    fn effect(&mut self, id: NodeId) {
        let saved = self.next;
        match self.p.kind(id) {
            NodeKind::Assign { target, .. }
            | NodeKind::Update {
                argument: target, ..
            } => {
                // With the variable as destination no copy is emitted.
                let slot = self.slot(target);
                self.to(id, slot);
            }
            _ => {
                let scratch = self.temp();
                self.to(id, scratch);
            }
        }
        self.next = saved;
    }

    fn stmt(&mut self, id: NodeId) {
        let p = self.p;
        let saved = self.next;
        match p.kind(id) {
            NodeKind::ExprStmt { expr, .. } => self.effect(expr),
            NodeKind::VarDecl { declarations, .. } => {
                for &declarator in p.list(declarations) {
                    if let NodeKind::Declarator {
                        target,
                        init: Some(init),
                    } = p.kind(declarator)
                    {
                        let slot = self.slot(target);
                        self.to(init, slot);
                    }
                }
            }
            NodeKind::Return { argument } => match argument {
                Some(argument) => {
                    let a = self.any(argument);
                    self.abc(rop::RET, a, 0, 0);
                }
                None => self.abc(rop::RETU, 0, 0, 0),
            },
            NodeKind::If {
                test,
                consequent,
                alternate,
            } => {
                let condition = self.any(test);
                let to_else = self.abx(rop::JMPF, condition, 0);
                self.next = saved;
                self.stmt(consequent);
                match alternate {
                    Some(alternate) => {
                        let to_end = self.abx(rop::JMP, 0, 0);
                        self.patch(to_else, self.out.code.len());
                        self.stmt(alternate);
                        self.patch(to_end, self.out.code.len());
                    }
                    None => self.patch(to_else, self.out.code.len()),
                }
            }
            NodeKind::Block { body } => {
                for &stmt in p.list(body) {
                    self.stmt(stmt);
                }
            }
            NodeKind::For { head, body } => {
                let NodeKind::ForHead { init, test, update } = p.kind(head) else {
                    return;
                };
                if let Some(init) = init {
                    if matches!(p.kind(init), NodeKind::VarDecl { .. }) {
                        self.stmt(init);
                    } else {
                        self.effect(init);
                    }
                }
                let top = self.out.code.len();
                let exit = test.map(|test| {
                    let condition = self.any(test);
                    self.next = saved;
                    self.abx(rop::JMPF, condition, 0)
                });
                self.stmt(body);
                if let Some(update) = update {
                    self.effect(update);
                }
                let back = self.abx(rop::JMP, 0, 0);
                self.patch(back, top);
                if let Some(exit) = exit {
                    self.patch(exit, self.out.code.len());
                }
            }
            NodeKind::While { test, body } => {
                let top = self.out.code.len();
                let condition = self.any(test);
                self.next = saved;
                let exit = self.abx(rop::JMPF, condition, 0);
                self.stmt(body);
                let back = self.abx(rop::JMP, 0, 0);
                self.patch(back, top);
                self.patch(exit, self.out.code.len());
            }
            _ => {}
        }
        self.next = saved;
    }
}

fn compile_register<V: Val>(p: &Program, r: &Resolved) -> RegisterCode<V> {
    let mut compiler = RegisterCompiler {
        p,
        r,
        out: RegisterCode {
            code: Vec::new(),
            consts: Vec::new(),
            entry: Vec::new(),
            registers: Vec::new(),
            params: Vec::new(),
            locals: Vec::new(),
        },
        next: 0,
        high: 0,
    };
    for func in &r.funcs {
        compiler.out.entry.push(compiler.out.code.len() as u32);
        compiler.next = func.slots;
        compiler.high = func.slots;
        for &stmt in &func.body {
            compiler.stmt(stmt);
        }
        compiler.abc(rop::RETU, 0, 0, 0);
        compiler.out.registers.push(compiler.high);
        compiler.out.params.push(func.params);
        compiler.out.locals.push(func.slots);
    }
    compiler.out
}

/// The register file. With `UNCHECKED` its accesses skip the bounds check.
struct Registers<V, const UNCHECKED: bool> {
    values: Vec<V>,
}

impl<V: Val, const UNCHECKED: bool> Registers<V, UNCHECKED> {
    #[inline(always)]
    fn get(&self, index: usize) -> V {
        if UNCHECKED {
            debug_assert!(index < self.values.len());
            // SAFETY: an instruction names registers below its function's
            // register count (the compiler above allocates them), and `CALL`
            // grows the file to hold the callee's window before entering it.
            unsafe { *self.values.get_unchecked(index) }
        } else {
            self.values[index]
        }
    }

    #[inline(always)]
    fn set(&mut self, index: usize, value: V) {
        if UNCHECKED {
            debug_assert!(index < self.values.len());
            // SAFETY: as for `get`.
            unsafe { *self.values.get_unchecked_mut(index) = value }
        } else {
            self.values[index] = value;
        }
    }
}

/// Returns the result and the number of instructions executed.
fn run_register<V: Val, const UNCHECKED: bool>(c: &RegisterCode<V>, main: usize) -> (V, u64) {
    let code = &c.code[..];
    let mut regs: Registers<V, UNCHECKED> = Registers {
        values: vec![V::UNDEFINED; 4096.max(c.registers[main] as usize)],
    };
    let mut frames: Vec<(usize, usize)> = Vec::new();
    let mut base = 0usize;
    let mut pc = c.entry[main] as usize;
    let mut executed = 0u64;
    macro_rules! arith {
        ($f:expr, $a:expr, $b:expr, $c:expr) => {{
            let value = $f(regs.get(base + $b), regs.get(base + $c));
            regs.set(base + $a, value);
        }};
    }
    loop {
        // The instruction fetch stays checked in both variants: a jump
        // target is data, not something the register allocator guarantees.
        let word = code[pc];
        pc += 1;
        executed += 1;
        let a = (word >> 8 & 0xFF) as usize;
        let b = (word >> 16 & 0xFF) as usize;
        let k = (word >> 24) as usize;
        let bx = (word >> 16) as usize;
        match word & 0xFF {
            rop::LOADI => regs.set(base + a, V::int(i32::from(bx as u16 as i16))),
            rop::LOADK => regs.set(base + a, c.consts[bx]),
            rop::MOVE => regs.set(base + a, regs.get(base + b)),
            rop::ADD => arith!(add, a, b, k),
            rop::SUB => arith!(sub, a, b, k),
            rop::MUL => arith!(mul, a, b, k),
            rop::REM => arith!(rem, a, b, k),
            rop::LT => arith!(|x, y| compare(BinaryOp::Lt, x, y), a, b, k),
            rop::LE => arith!(|x, y| compare(BinaryOp::LtEq, x, y), a, b, k),
            rop::GT => arith!(|x, y| compare(BinaryOp::Gt, x, y), a, b, k),
            rop::GE => arith!(|x, y| compare(BinaryOp::GtEq, x, y), a, b, k),
            rop::EQ => arith!(|x, y| compare(BinaryOp::StrictEq, x, y), a, b, k),
            rop::NE => arith!(|x, y| compare(BinaryOp::StrictNotEq, x, y), a, b, k),
            rop::NEG => regs.set(base + a, negate(regs.get(base + b))),
            rop::JMP => pc = (word >> 8) as usize,
            rop::JMPF => {
                if !regs.get(base + a).truthy() {
                    pc = bx;
                }
            }
            rop::CALL => {
                frames.push((pc, base));
                base += a;
                // Room for the callee's window and for any register an
                // instruction of it can name (operands are 8 bits).
                let needed = base + (c.registers[bx] as usize).max(256);
                if regs.values.len() < needed {
                    regs.values.resize(needed * 2, V::UNDEFINED);
                }
                // Variables that are not parameters start out undefined.
                for register in c.params[bx]..c.locals[bx] {
                    regs.set(base + register as usize, V::UNDEFINED);
                }
                pc = c.entry[bx] as usize;
            }
            op => {
                let v = if op == rop::RET {
                    regs.get(base + a)
                } else {
                    V::UNDEFINED
                };
                match frames.pop() {
                    Some((return_pc, caller_base)) => {
                        // Register 0 of this window is the caller's result register.
                        regs.set(base, v);
                        pc = return_pc;
                        base = caller_base;
                    }
                    None => return (v, executed),
                }
            }
        }
    }
}

// ----- measurement -----

/// Best wall-clock time of seven runs, in seconds, and the result. The best
/// run matters because the machine has fast and slow cores and other work.
fn best<T>(mut run: impl FnMut() -> T) -> (T, f64) {
    let mut best = f64::INFINITY;
    let mut result = None;
    for _ in 0..7 {
        let started = Instant::now();
        let value = std::hint::black_box(run());
        best = best.min(started.elapsed().as_secs_f64());
        result = Some(value);
    }
    match result {
        Some(result) => (result, best),
        None => unreachable!("the loop ran"),
    }
}

fn measure(name: &str, source: &str) -> Result<(), String> {
    let iterations: f64 = source
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("// iterations: "))
        .and_then(|n| n.trim().parse().ok())
        .ok_or("the first line must be '// iterations: N'")?;
    let program = feather_js::parse_script(source).map_err(|e| e[0].to_string())?;
    let r = resolve(&program)?;
    let stack_wide = compile_stack::<Wide>(&program, &r);
    let stack_boxed = compile_stack::<Boxed>(&program, &r);
    let register_wide = compile_register::<Wide>(&program, &r);
    let register_boxed = compile_register::<Boxed>(&program, &r);

    let (tree, tree_time) = best(|| run_tree::<Wide>(&program, &r));
    let (tree_b, tree_b_time) = best(|| run_tree::<Boxed>(&program, &r));
    let ((stack, stack_count), stack_time) = best(|| run_stack(&stack_wide, r.main));
    let ((stack_b, _), stack_b_time) = best(|| run_stack(&stack_boxed, r.main));
    let ((register, register_count), register_time) =
        best(|| run_register::<Wide, false>(&register_wide, r.main));
    let ((register_b, _), register_b_time) =
        best(|| run_register::<Boxed, false>(&register_boxed, r.main));
    let ((unchecked, _), unchecked_time) =
        best(|| run_register::<Boxed, true>(&register_boxed, r.main));

    let expected = tree.show();
    let all = [
        stack.show(),
        register.show(),
        tree_b.show(),
        stack_b.show(),
        register_b.show(),
        unchecked.show(),
    ];
    if all.iter().any(|result| *result != expected) {
        return Err(format!("results differ: {expected} and {all:?}"));
    }
    let ns = |seconds: f64| seconds * 1e9 / iterations;
    println!(
        "{name:<11} {:>6.2} {:>6.2} {:>6.2}   {:>6.2} {:>6.2} {:>6.2}   {:>6.2}   {:>5.1} {:>5.1}   {:>5} {:>5} {:>5}   {expected}",
        ns(tree_time),
        ns(stack_time),
        ns(register_time),
        ns(tree_b_time),
        ns(stack_b_time),
        ns(register_b_time),
        ns(unchecked_time),
        stack_count as f64 / iterations,
        register_count as f64 / iterations,
        program.node_count() * std::mem::size_of::<feather_js::Node>(),
        stack_boxed.code.len() + stack_boxed.consts.len() * 8,
        register_boxed.code.len() * 4 + register_boxed.consts.len() * 8,
    );
    Ok(())
}

fn main() {
    println!("nanoseconds per iteration, best of 7 runs");
    println!(
        "{:<11} {:^20}   {:^20}   {:>6}   {:^11}   {:^17}",
        "", "16-byte values", "8-byte values", "8-byte", "instr/iter", "bytes of code"
    );
    println!(
        "{:<11} {:>6} {:>6} {:>6}   {:>6} {:>6} {:>6}   {:>6}   {:>5} {:>5}   {:>5} {:>5} {:>5}   result",
        "program",
        "tree",
        "stack",
        "reg",
        "tree",
        "stack",
        "reg",
        "reg-uc",
        "stack",
        "reg",
        "tree",
        "stack",
        "reg"
    );
    let programs = [
        ("int_loop", include_str!("../harness/spike/int_loop.js")),
        ("float_loop", include_str!("../harness/spike/float_loop.js")),
        ("call_loop", include_str!("../harness/spike/call_loop.js")),
        ("fib", include_str!("../harness/spike/fib.js")),
    ];
    let mut failed = false;
    for (name, source) in programs {
        if let Err(message) = measure(name, source) {
            eprintln!("{name}: {message}");
            failed = true;
        }
    }
    println!("reg-uc: the register machine without bounds checks on registers (unsafe)");
    if failed {
        std::process::exit(1);
    }
}
