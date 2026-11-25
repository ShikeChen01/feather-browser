//! The syntax tree.
//!
//! Nodes live in one `Vec<Node>` and refer to each other by [`NodeId`], a
//! non-zero `u32`. A node is 24 bytes: an 8-byte source span and a 16-byte
//! [`NodeKind`]. Child lists are slices of a shared `Vec<NodeId>` named by a
//! [`NodeList`] (offset and length). Names and string values are [`Atom`]s.
//! Functions keep their details in a side table indexed by [`FuncId`], which
//! is dense and so convenient as a key for per-function interpreter data.

use crate::atom::{Atom, Interner};
use std::num::NonZeroU32;

/// Index of a node in the arena. `Option<NodeId>` is four bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct NodeId(NonZeroU32);

impl NodeId {
    #[inline]
    pub(crate) fn from_index(index: usize) -> NodeId {
        match NonZeroU32::new(index as u32) {
            Some(v) => NodeId(v),
            None => panic!("node index 0 is reserved"),
        }
    }

    /// Position in the node arena (never 0).
    #[inline]
    pub fn index(self) -> usize {
        self.0.get() as usize
    }
}

/// Half-open byte range in the UTF-8 source text.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    #[inline]
    pub fn new(start: u32, end: u32) -> Span {
        Span { start, end }
    }

    #[inline]
    pub fn len(self) -> u32 {
        self.end.saturating_sub(self.start)
    }

    #[inline]
    pub fn is_empty(self) -> bool {
        self.end <= self.start
    }
}

/// A run of child ids in the tree's shared list storage.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct NodeList {
    pub(crate) start: u32,
    pub(crate) len: u32,
}

impl NodeList {
    pub const EMPTY: NodeList = NodeList { start: 0, len: 0 };

    #[inline]
    pub fn len(self) -> usize {
        self.len as usize
    }

    #[inline]
    pub fn is_empty(self) -> bool {
        self.len == 0
    }
}

/// Index into [`Program::functions`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct FuncId(pub(crate) u32);

impl FuncId {
    #[inline]
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SourceKind {
    Script,
    Module,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum UnaryOp {
    Minus,
    Plus,
    Not,
    BitNot,
    Typeof,
    Void,
    Delete,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum UpdateOp {
    Increment,
    Decrement,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum BinaryOp {
    Eq,
    NotEq,
    StrictEq,
    StrictNotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    Shl,
    Shr,
    UShr,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Exp,
    BitOr,
    BitXor,
    BitAnd,
    In,
    Instanceof,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum LogicalOp {
    And,
    Or,
    Coalesce,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum AssignOp {
    Assign,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Exp,
    Shl,
    Shr,
    UShr,
    BitOr,
    BitXor,
    BitAnd,
    And,
    Or,
    Coalesce,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum VarKind {
    Var,
    Let,
    Const,
    /// `using x = resource;` (explicit resource management): a constant
    /// whose value is disposed when its scope is left.
    Using,
    /// `await using x = resource;`: disposal is awaited.
    AwaitUsing,
}

/// What a property or class method defines.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum PropKind {
    /// `key: value`, a shorthand, or a method.
    Init,
    Get,
    Set,
}

/// Flags of an object-literal property or object-pattern property.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PropFlags {
    pub kind: PropKind,
    /// `[key]: value`
    pub computed: bool,
    /// `{ a }` or `{ a = 1 }`
    pub shorthand: bool,
    /// `{ a() {} }`, including generator and async methods.
    pub method: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum MethodKind {
    Method,
    Get,
    Set,
    Constructor,
}

/// A syntax tree node: where it is and what it is.
#[derive(Clone, Copy, Debug)]
pub struct Node {
    pub span: Span,
    pub kind: NodeKind,
}

/// The payload of a node. 16 bytes.
///
/// Conventions:
/// * Binding positions (declarations, parameters, catch parameters) hold a
///   *binding pattern*: `BindingIdent`, `ArrayPattern`, `ObjectPattern`,
///   possibly wrapped in `WithDefault` or `Rest`.
/// * Assignment targets hold an *assignment pattern*: the same pattern kinds,
///   but their leaves are `Ident`, `Member`, `Index` or `PrivateMember`
///   expressions (possibly inside `Paren`).
/// * Property keys are `Name`, `String`, `Number`, `BigInt` or `PrivateName`
///   nodes, or any expression when the `computed` flag is set.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum NodeKind {
    /// Placeholder in arena slot 0; never part of a tree.
    Invalid,

    // ----- roots -----
    Script {
        body: NodeList,
    },
    Module {
        body: NodeList,
    },

    // ----- expressions -----
    /// Identifier reference.
    Ident(Atom),
    This,
    /// Only as the object of `Member`/`Index` or the callee of `Call`.
    Super,
    NewTarget,
    ImportMeta,
    Null,
    Bool(bool),
    Number(f64),
    /// Digits as written, without separators or the `n` suffix
    /// (may start with `0x`, `0o` or `0b`).
    BigInt(Atom),
    String(Atom),
    RegExp {
        pattern: Atom,
        flags: Atom,
    },
    /// `parts` alternates `TemplateElement`, expression, ..., `TemplateElement`.
    Template {
        parts: NodeList,
    },
    /// `cooked` is `None` after an invalid escape (tagged templates only).
    TemplateElement {
        cooked: Option<Atom>,
        raw: Atom,
    },
    TaggedTemplate {
        tag: NodeId,
        quasi: NodeId,
    },
    /// Elements are expressions, `Spread` or `Elision`.
    /// `spread_comma` records a comma after a spread element, which matters
    /// only while the literal may still become a pattern.
    Array {
        elements: NodeList,
        spread_comma: bool,
    },
    /// A hole in an array literal or array pattern.
    Elision,
    /// Members are `Property` or `Spread`.
    Object {
        properties: NodeList,
        spread_comma: bool,
    },
    /// In an object literal `value` is an expression (a `Function` for methods
    /// and accessors); in an object pattern it is a pattern element.
    Property {
        key: NodeId,
        value: NodeId,
        flags: PropFlags,
    },
    /// Non-computed IdentifierName used as a property key.
    Name(Atom),
    /// `#name` as a class member key.
    PrivateName(Atom),
    Function(FuncId),
    Arrow(FuncId),
    Class {
        name: Option<NodeId>,
        superclass: Option<NodeId>,
        body: NodeId,
    },
    Unary {
        op: UnaryOp,
        argument: NodeId,
    },
    Update {
        op: UpdateOp,
        prefix: bool,
        argument: NodeId,
    },
    Binary {
        op: BinaryOp,
        left: NodeId,
        right: NodeId,
    },
    Logical {
        op: LogicalOp,
        left: NodeId,
        right: NodeId,
    },
    /// `target` is an assignment pattern or simple target.
    Assign {
        op: AssignOp,
        target: NodeId,
        value: NodeId,
    },
    Conditional {
        test: NodeId,
        consequent: NodeId,
        alternate: NodeId,
    },
    /// `optional` marks `callee?.(args)`.
    Call {
        callee: NodeId,
        arguments: NodeList,
        optional: bool,
    },
    New {
        callee: NodeId,
        arguments: NodeList,
    },
    /// `object.property`; `optional` marks `object?.property`.
    Member {
        object: NodeId,
        property: Atom,
        optional: bool,
    },
    /// `object[index]`; `optional` marks `object?.[index]`.
    Index {
        object: NodeId,
        index: NodeId,
        optional: bool,
    },
    /// `object.#name`
    PrivateMember {
        object: NodeId,
        name: Atom,
        optional: bool,
    },
    /// `#name in object`
    PrivateIn {
        name: Atom,
        object: NodeId,
    },
    /// The extent of one optional chain: short-circuiting on a `?.` inside
    /// `expr` skips to the end of this node.
    OptionalChain {
        expr: NodeId,
    },
    Sequence {
        expressions: NodeList,
    },
    Spread {
        argument: NodeId,
    },
    Yield {
        argument: Option<NodeId>,
        delegate: bool,
    },
    Await {
        argument: NodeId,
    },
    ImportCall {
        source: NodeId,
        options: Option<NodeId>,
    },
    /// A parenthesised expression, kept because parentheses are significant
    /// for function-name inference and for some early errors.
    Paren {
        expr: NodeId,
    },

    // ----- patterns -----
    BindingIdent(Atom),
    /// Elements are pattern elements, `Rest` or `Elision`.
    ArrayPattern {
        elements: NodeList,
    },
    /// Members are `Property` or `Rest`.
    ObjectPattern {
        properties: NodeList,
    },
    /// `target = default`
    WithDefault {
        target: NodeId,
        default: NodeId,
    },
    Rest {
        argument: NodeId,
    },

    // ----- statements and declarations -----
    /// `var`, `let`, `const`, `using` or `await using`, as a statement or in
    /// a `for` head.
    VarDecl {
        kind: VarKind,
        declarations: NodeList,
    },
    Declarator {
        target: NodeId,
        init: Option<NodeId>,
    },
    FunctionDecl(FuncId),
    /// `name` is absent only for `export default class {}`.
    ClassDecl {
        name: Option<NodeId>,
        superclass: Option<NodeId>,
        body: NodeId,
    },
    /// Members are `ClassMethod`, `ClassField` or `StaticBlock`.
    ClassBody {
        members: NodeList,
    },
    ClassMethod {
        key: NodeId,
        value: NodeId,
        kind: MethodKind,
        is_static: bool,
        computed: bool,
    },
    ClassField {
        key: NodeId,
        value: Option<NodeId>,
        is_static: bool,
        computed: bool,
    },
    StaticBlock {
        body: NodeList,
    },
    Empty,
    Block {
        body: NodeList,
    },
    /// The statement list of a function.
    FunctionBody {
        body: NodeList,
    },
    /// `directive` marks a member of a directive prologue.
    ExprStmt {
        expr: NodeId,
        directive: bool,
    },
    If {
        test: NodeId,
        consequent: NodeId,
        alternate: Option<NodeId>,
    },
    For {
        head: NodeId,
        body: NodeId,
    },
    /// `init` is a `VarDecl` or an expression.
    ForHead {
        init: Option<NodeId>,
        test: Option<NodeId>,
        update: Option<NodeId>,
    },
    /// `left` is a `VarDecl` with one declarator, or an assignment pattern.
    ForIn {
        left: NodeId,
        right: NodeId,
        body: NodeId,
    },
    ForOf {
        left: NodeId,
        right: NodeId,
        body: NodeId,
        is_await: bool,
    },
    While {
        test: NodeId,
        body: NodeId,
    },
    DoWhile {
        body: NodeId,
        test: NodeId,
    },
    Return {
        argument: Option<NodeId>,
    },
    Break {
        label: Option<Atom>,
    },
    Continue {
        label: Option<Atom>,
    },
    Throw {
        argument: NodeId,
    },
    /// `handler` is a `Catch`; `block` and `finalizer` are `Block`s.
    Try {
        block: NodeId,
        handler: Option<NodeId>,
        finalizer: Option<NodeId>,
    },
    Catch {
        param: Option<NodeId>,
        body: NodeId,
    },
    Switch {
        discriminant: NodeId,
        cases: NodeList,
    },
    /// `test` is `None` for `default:`.
    Case {
        test: Option<NodeId>,
        body: NodeList,
    },
    Labeled {
        label: Atom,
        body: NodeId,
    },
    With {
        object: NodeId,
        body: NodeId,
    },
    Debugger,

    // ----- modules -----
    /// `specifiers` are `ImportDefault`, `ImportNamespace` or `ImportNamed`.
    ImportDecl {
        specifiers: NodeList,
        request: NodeId,
    },
    /// A module specifier with its import attributes (`ImportAttribute`s).
    ModuleRequest {
        source: Atom,
        attributes: NodeList,
    },
    ImportAttribute {
        key: Atom,
        value: Atom,
    },
    ImportDefault {
        local: Atom,
    },
    ImportNamespace {
        local: Atom,
    },
    ImportNamed {
        imported: Atom,
        local: Atom,
    },
    /// `export { a as b }` or `export { a as b } from "mod"`.
    ExportNamed {
        specifiers: NodeList,
        request: Option<NodeId>,
    },
    ExportSpecifier {
        local: Atom,
        exported: Atom,
    },
    /// `export * from "mod"` or `export * as name from "mod"`.
    ExportAll {
        exported: Option<Atom>,
        request: NodeId,
    },
    /// `export var ...`, `export function ...`, `export class ...`
    ExportDecl {
        declaration: NodeId,
    },
    /// `declaration` is a `FunctionDecl`, a `ClassDecl` or an expression.
    ExportDefault {
        declaration: NodeId,
    },
}

const _: () = assert!(std::mem::size_of::<NodeKind>() == 16);
const _: () = assert!(std::mem::size_of::<Node>() == 24);
const _: () = assert!(std::mem::size_of::<Option<NodeId>>() == 4);
const _: () = assert!(std::mem::size_of::<Option<Atom>>() == 4);

/// Properties of a function. A set of bit flags.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct FunctionFlags(pub u16);

impl FunctionFlags {
    pub const ASYNC: FunctionFlags = FunctionFlags(1);
    pub const GENERATOR: FunctionFlags = FunctionFlags(1 << 1);
    pub const ARROW: FunctionFlags = FunctionFlags(1 << 2);
    /// Arrow function whose body is an expression rather than a block.
    pub const EXPRESSION_BODY: FunctionFlags = FunctionFlags(1 << 3);
    /// The function's code is strict.
    pub const STRICT: FunctionFlags = FunctionFlags(1 << 4);
    /// Method, accessor or constructor (has a home object, no `prototype`).
    pub const METHOD: FunctionFlags = FunctionFlags(1 << 5);
    pub const GETTER: FunctionFlags = FunctionFlags(1 << 6);
    pub const SETTER: FunctionFlags = FunctionFlags(1 << 7);
    pub const CLASS_CONSTRUCTOR: FunctionFlags = FunctionFlags(1 << 8);
    /// Constructor of a class with an `extends` clause.
    pub const DERIVED_CONSTRUCTOR: FunctionFlags = FunctionFlags(1 << 9);
    /// Parameters are plain identifiers: no defaults, patterns or rest.
    pub const SIMPLE_PARAMS: FunctionFlags = FunctionFlags(1 << 10);
    /// `arguments` is referenced here or in a nested arrow function.
    pub const USES_ARGUMENTS: FunctionFlags = FunctionFlags(1 << 11);
    /// `this`, `super` or `new.target` is used here or in a nested arrow.
    pub const USES_THIS: FunctionFlags = FunctionFlags(1 << 12);
    /// A direct `eval(...)` call occurs here or in a nested function, so
    /// every binding visible from here may be read or written by name.
    pub const DIRECT_EVAL: FunctionFlags = FunctionFlags(1 << 13);

    #[inline]
    pub fn contains(self, other: FunctionFlags) -> bool {
        self.0 & other.0 == other.0
    }

    #[inline]
    pub fn insert(&mut self, other: FunctionFlags) {
        self.0 |= other.0;
    }
}

impl std::ops::BitOr for FunctionFlags {
    type Output = FunctionFlags;
    fn bitor(self, rhs: FunctionFlags) -> FunctionFlags {
        FunctionFlags(self.0 | rhs.0)
    }
}

impl std::fmt::Debug for FunctionFlags {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        const NAMES: [(FunctionFlags, &str); 14] = [
            (FunctionFlags::ASYNC, "async"),
            (FunctionFlags::GENERATOR, "generator"),
            (FunctionFlags::ARROW, "arrow"),
            (FunctionFlags::EXPRESSION_BODY, "expression-body"),
            (FunctionFlags::STRICT, "strict"),
            (FunctionFlags::METHOD, "method"),
            (FunctionFlags::GETTER, "getter"),
            (FunctionFlags::SETTER, "setter"),
            (FunctionFlags::CLASS_CONSTRUCTOR, "constructor"),
            (FunctionFlags::DERIVED_CONSTRUCTOR, "derived"),
            (FunctionFlags::SIMPLE_PARAMS, "simple-params"),
            (FunctionFlags::USES_ARGUMENTS, "uses-arguments"),
            (FunctionFlags::USES_THIS, "uses-this"),
            (FunctionFlags::DIRECT_EVAL, "direct-eval"),
        ];
        let mut first = true;
        for (flag, name) in NAMES {
            if self.contains(flag) {
                if !first {
                    f.write_str(",")?;
                }
                f.write_str(name)?;
                first = false;
            }
        }
        Ok(())
    }
}

/// Side-table record of a function, method, accessor or arrow function.
#[derive(Clone, Copy, Debug)]
pub struct FunctionData {
    /// Declared name; `None` for anonymous functions, arrows and methods
    /// (a method's name is its property key).
    pub name: Option<Atom>,
    /// Binding patterns, one per formal parameter.
    pub params: NodeList,
    /// A `FunctionBody`, or an expression if `EXPRESSION_BODY` is set.
    pub body: NodeId,
    pub flags: FunctionFlags,
}

/// A parsed script or module: the node arena and everything it refers to.
#[derive(Debug)]
pub struct Program {
    pub kind: SourceKind,
    /// The `Script` or `Module` node.
    pub root: NodeId,
    /// True if the top level is strict code (a module, or a script with a
    /// `"use strict"` directive).
    pub strict: bool,
    pub(crate) nodes: Vec<Node>,
    pub(crate) lists: Vec<NodeId>,
    pub(crate) functions: Vec<FunctionData>,
    pub(crate) atoms: Interner,
}

impl Program {
    #[inline]
    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.index()]
    }

    #[inline]
    pub fn kind(&self, id: NodeId) -> NodeKind {
        self.nodes[id.index()].kind
    }

    #[inline]
    pub fn span(&self, id: NodeId) -> Span {
        self.nodes[id.index()].span
    }

    /// The children named by a list.
    #[inline]
    pub fn list(&self, list: NodeList) -> &[NodeId] {
        &self.lists[list.start as usize..(list.start + list.len) as usize]
    }

    #[inline]
    pub fn function(&self, id: FuncId) -> &FunctionData {
        &self.functions[id.index()]
    }

    /// All functions, in the order their bodies were completed.
    pub fn functions(&self) -> &[FunctionData] {
        &self.functions
    }

    /// The string table.
    pub fn atoms(&self) -> &Interner {
        &self.atoms
    }

    /// Text of an atom (lone surrogates become U+FFFD).
    pub fn text(&self, atom: Atom) -> std::borrow::Cow<'_, str> {
        self.atoms.to_str_lossy(atom)
    }

    /// Number of nodes in the arena, including the reserved slot 0 and nodes
    /// orphaned by cover-grammar reinterpretation.
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// The whole arena, in creation order. Slot 0 is the reserved `Invalid`
    /// node; `nodes()[id.index()]` is `node(id)`. Some slots are unreachable
    /// from the root, so walk from `root` to visit the program.
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// Statements of the script or module.
    pub fn body(&self) -> &[NodeId] {
        match self.kind(self.root) {
            NodeKind::Script { body } | NodeKind::Module { body } => self.list(body),
            _ => &[],
        }
    }

    /// Approximate heap memory held by the tree, in bytes.
    pub fn heap_bytes(&self) -> usize {
        self.nodes.capacity() * std::mem::size_of::<Node>()
            + self.lists.capacity() * std::mem::size_of::<NodeId>()
            + self.functions.capacity() * std::mem::size_of::<FunctionData>()
            + self.atoms.heap_bytes()
    }
}
