//! The heap of one agent: a few vectors, no allocation per object.
//!
//! * `objects`: one 16-byte [`ObjRec`] per object: its shape, the offset of
//!   its slot block, its elements, and a word of kind, flags, slot capacity
//!   and generation. A record never moves; an [`ObjRef`] is its index.
//! * `slots`: one store of values in blocks of power-of-two sizes with free
//!   lists. An object's named properties (preceded by the internal slots of
//!   its kind) are a block; dense elements are another. A block has exactly
//!   one owner.
//! * `sparse`: ordered maps for elements that are mostly holes or carry
//!   attributes.
//! * `strings`, `symbols` and `shapes`: see `string.rs` and `shape.rs`.
//!
//! Environments, accessor pairs and the lists native code keeps are object
//! records too (kinds [`Kind::Env`], [`Kind::Pair`], [`Kind::List`]), so the
//! collector has one thing to trace.
//!
//! Nothing here can fail or panic on a script's behalf. A stale reference
//! (generation mismatch) or an allocation beyond the hard limit *poisons*
//! the heap: the operation acts on a reserved dummy record, and the
//! interpreter terminates the script at its next safepoint.

pub(crate) mod buffer;
pub(crate) mod collection;
pub(crate) mod gc;
pub(crate) mod intl;
pub(crate) mod objtable;
pub(crate) mod shape;
pub(crate) mod string;
pub(crate) mod weak;

use crate::value::{BigRef, ObjRef, StrRef, SymRef, Value};
use feather_bigint::BigInt;
use shape::ShapeTable;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::Arc;
use string::StringTable;

/// What an object record is. Decides its internal slots and which exotic
/// behaviour its internal methods have.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum Kind {
    /// A record on the free list.
    Free = 0,
    Ordinary,
    /// Array exotic object. Dense elements have no trailing unrepresented
    /// part: the array's length is the element count (or the `length` of
    /// its sparse table).
    Array,
    /// Function compiled from source. Slots: code, environment, home object.
    Closure,
    /// Built-in function. Slots: native id, realm, then captured values.
    Native,
    /// Bound function exotic object. Slots: target, bound this, argument list.
    Bound,
    /// Has [[ErrorData]].
    Error,
    /// Wrappers. Slot: the primitive.
    BooleanObj,
    NumberObj,
    StringObj,
    SymbolObj,
    BigIntObj,
    /// Arguments exotic object. Slot: the environment its mapped elements
    /// alias, or undefined.
    Arguments,
    /// Declarative environment record. Slot: parent environment. Its shape
    /// names the bindings.
    Env,
    /// Object environment record of a `with` statement. Slots: parent, object.
    WithEnv,
    /// Getter and setter of an accessor property. Slots: get, set.
    Pair,
    /// State of a `for-in` loop. Slots: object, key list, position.
    ForIn,
    /// A list of values for the engine's own use (dense elements only).
    List,
    /// Built-in iterators. Slots: target, position, kind.
    ArrayIterator,
    StringIterator,
    /// Iterator record held by bytecode. Slots: iterator, next method, done.
    IteratorRecord,
    /// `JSON.rawJSON` object ([[IsRawJSON]]).
    RawJson,
    /// `RegExp` object. Slots: regex id (raw), original source, original flags.
    RegExp,
    /// `RegExp` string iterator (`matchAll`). Slots: matcher, string, flags bits, done.
    RegExpStringIterator,
    /// `Date` object. Slot 0: `[[DateValue]]` as `Value::double(f64)`.
    Date,
    /// Unique private name identity created per class evaluation.
    /// Slots: kind (`PRIV_*`), description string, method/getter closure, setter closure.
    PrivateName,
    /// Private environment record (slot 0: parent env; slots 1..: `PrivateName` objects).
    PrivateEnv,
    /// Generator object (27.5). Slot 0: generator side-table id (`Value::raw`).
    Generator,
    /// `Map` object (24.1). Slot 0: map side-table id (`Value::raw`).
    Map,
    /// `Map` iterator (24.1.5). Slots: target map (or undefined), cursor (`Value::raw`), kind.
    MapIterator,
    /// `Set` object (24.2). Slot 0: set side-table id (`Value::raw`).
    Set,
    /// `Set` iterator (24.2.5). Slots: target set (or undefined), cursor (`Value::raw`), kind.
    SetIterator,
    /// `WeakMap` object (24.3). Slot 0: weak-map side-table id (`Value::raw`).
    WeakMap,
    /// `WeakSet` object (24.4). Slot 0: weak-set side-table id (`Value::raw`).
    WeakSet,
    /// Proxy exotic object (10.5). Slots: `[[ProxyTarget]]`, `[[ProxyHandler]]`
    /// (`Value::NULL` when revoked). Flags: `F_K1` = callable, `F_K2` = constructible.
    Proxy,
    /// `Iterator.from` wrapper (27.1.3.2.1). Slots: `[[Iterated]].[[Iterator]]`, `[[NextMethod]]`.
    WrapForValidIterator,
    /// Lazy iterator helper (27.1.2.1): `map`, `filter`, `take`, `drop`, `flatMap`, `concat`.
    /// 7 internal slots: meta, underlying iter/next, aux, counter/cursor, inner iter/next.
    IteratorHelper,
    /// Promise (27.2). Slots: state, result, reaction list, is-handled,
    /// already-resolved flag of the engine's own capability
    /// (`builtins::promise`).
    Promise,
    /// `%AsyncFromSyncIteratorPrototype%` object (27.1.6). Slots: sync
    /// iterator record.
    AsyncFromSyncIterator,
    /// An object of the embedder (a DOM wrapper, say): an ordinary object
    /// whose slot 0 holds the host's data word (`Value::double`, an
    /// integer below 2^53), then any further internal values the host
    /// keeps on it, which the collector traces like properties.
    Host,
    /// `DisposableStack` (27.3 of explicit resource management). Slots:
    /// the dispose capability (an internal list, `builtins::disposable`),
    /// disposed flag.
    DisposableStack,
    /// `AsyncDisposableStack`, laid out the same way.
    AsyncDisposableStack,
    /// The target of a module namespace proxy (`vm::module`): an ordinary
    /// object whose slot 0 is the module's index.
    Namespace,
    /// `ArrayBuffer` or, with `F_K1`, `SharedArrayBuffer` (25.1, 25.2).
    /// Slot 0: the id of its bytes in `Heap::buffers` (`Value::raw`).
    ArrayBuffer,
    /// Typed array (10.4.5, 23.2). Slots: the buffer object, the element
    /// type and flags (`Value::raw`, `vm::typed`), byte offset, length
    /// (both numbers; the length is unused while it tracks the buffer).
    TypedArray,
    /// `DataView` (25.3). Slots: the buffer object, flags (`Value::raw`),
    /// byte offset, byte length.
    DataView,
    /// `WeakRef` (26.1). Slot 0: the id of its target in `Heap::weak_refs`
    /// (`Value::raw`; `heap::weak`).
    WeakRef,
    /// `FinalizationRegistry` (26.2). Slots: the id of its cells in
    /// `Heap::registries` (`Value::raw`), the cleanup callback.
    FinalizationRegistry,
    /// An `Intl` service object (ECMA-402: `Intl.Collator`, ...). Slot 0:
    /// the id of its Rust state (which owns the ICU handles) in
    /// `Heap::intl` (`Value::raw`; `heap::intl`); further slots belong to
    /// `builtins::intl`. The collector drops the state with the object.
    Intl,
    /// A `Temporal` object (`builtins::temporal`); its slots hold every
    /// internal field.
    Temporal,
}

pub(crate) const PRIV_FIELD: i32 = 0;
pub(crate) const PRIV_METHOD: i32 = 1;
pub(crate) const PRIV_ACCESSOR: i32 = 2;

/// Execution state of a generator object (ECMA-262 27.5.2).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum GenState {
    SuspendedStart,
    SuspendedYield,
    Executing,
    Completed,
}

/// `[[AsyncGeneratorState]]` (27.6.2), kept as an integer in slot 2 of an
/// async generator object.
pub(crate) const AGEN_SUSPENDED_START: i32 = 0;
pub(crate) const AGEN_SUSPENDED_YIELD: i32 = 1;
pub(crate) const AGEN_EXECUTING: i32 = 2;
pub(crate) const AGEN_DRAINING: i32 = 3;
pub(crate) const AGEN_COMPLETED: i32 = 4;
/// Kinds of the requests in an async generator's queue.
pub(crate) const AGEN_NEXT: i32 = 0;
pub(crate) const AGEN_THROW: i32 = 1;
pub(crate) const AGEN_RETURN: i32 = 2;

/// How a generator is being resumed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ResumeKind {
    Next,
    Throw,
    Return,
}

/// What instruction paused a suspended generator.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SuspendKind {
    /// Paused at `op::GeneratorStart` before the first body statement.
    Start,
    /// Paused at `op::Yield`: `dst` receives the resumed value, `return_pc` handles `.return()`.
    Yield { dst: u8, return_pc: u32 },
    /// Paused at `op::YieldRaw`: writes `(received, kind)` into `(val_reg, kind_reg)`.
    YieldRaw { val_reg: u8, kind_reg: u8 },
    /// Paused at `op::Await` of an async function: `dst` receives the
    /// fulfilled value; a rejection is thrown at the `await`.
    Await { dst: u8 },
    /// An async generator resumed with `return` at a `yield` awaits the
    /// returned value (27.6.3.7 AsyncGeneratorUnwrapYieldResumption): the
    /// fulfilled value goes to `dst` and the frame goes on at `return_pc`;
    /// a rejection is thrown at the `yield`.
    AwaitReturn { dst: u8, return_pc: u32 },
    /// The same at the `yield` of a `yield*` (`op::AsyncGenYieldRaw`): the
    /// value goes to `val_reg`, and `kind_reg` says 2 (return) or 1 (throw).
    AwaitReturnRaw { val_reg: u8, kind_reg: u8 },
}

/// GC-traced state of a generator object stored in `Heap::generators`.
pub(crate) struct GeneratorData {
    pub state: GenState,
    pub suspend: SuspendKind,
    pub script: u32,
    pub func: u32,
    pub pc: u32,
    pub env: Value,
    pub callee: Value,
    pub new_target: Value,
    pub args: Value,
    pub this: Value,
    pub flags: u32,
    pub realm: u32,
    /// Saved register window (`regs[base..base+nregs]`). Empty while `Executing` or `Completed`.
    pub regs: Vec<Value>,
    /// The frame of an async generator (27.6): its object has the request
    /// queue in slot 1 and the generator state in slot 2.
    pub async_gen: bool,
}

const GENERATOR_BASE_BYTES: usize = 96;

impl Kind {
    fn from_bits(bits: u32) -> Kind {
        const ALL: [Kind; 50] = [
            Kind::Free,
            Kind::Ordinary,
            Kind::Array,
            Kind::Closure,
            Kind::Native,
            Kind::Bound,
            Kind::Error,
            Kind::BooleanObj,
            Kind::NumberObj,
            Kind::StringObj,
            Kind::SymbolObj,
            Kind::BigIntObj,
            Kind::Arguments,
            Kind::Env,
            Kind::WithEnv,
            Kind::Pair,
            Kind::ForIn,
            Kind::List,
            Kind::ArrayIterator,
            Kind::StringIterator,
            Kind::IteratorRecord,
            Kind::RawJson,
            Kind::RegExp,
            Kind::RegExpStringIterator,
            Kind::Date,
            Kind::PrivateName,
            Kind::PrivateEnv,
            Kind::Generator,
            Kind::Map,
            Kind::MapIterator,
            Kind::Set,
            Kind::SetIterator,
            Kind::WeakMap,
            Kind::WeakSet,
            Kind::Proxy,
            Kind::WrapForValidIterator,
            Kind::IteratorHelper,
            Kind::Promise,
            Kind::AsyncFromSyncIterator,
            Kind::Host,
            Kind::DisposableStack,
            Kind::AsyncDisposableStack,
            Kind::Namespace,
            Kind::ArrayBuffer,
            Kind::TypedArray,
            Kind::DataView,
            Kind::WeakRef,
            Kind::FinalizationRegistry,
            Kind::Intl,
            Kind::Temporal,
        ];
        ALL.get(bits as usize).copied().unwrap_or(Kind::Free)
    }

    /// Callable kinds.
    #[inline]
    pub(crate) fn is_function(self) -> bool {
        matches!(self, Kind::Closure | Kind::Native | Kind::Bound)
    }
}

/// One frame of an error's stack: where a function of a script was.
#[derive(Clone, Copy, Debug)]
pub(crate) struct StackFrame {
    pub script: u32,
    pub func: u32,
    pub pc: u32,
}

/// What the recorded stack of an error is charged.
pub(crate) fn stack_bytes(frames: usize) -> usize {
    32 + frames * std::mem::size_of::<StackFrame>()
}

/// [[Extensible]] is false.
pub(crate) const F_NONEXT: u32 = 1;
/// `elems` is an index into the sparse tables, not a slot block.
pub(crate) const F_SPARSE: u32 = 2;
/// Function: `length`, `name` and `prototype` are not materialised yet.
/// Global object: some slots hold [`Value::lazy`] markers.
pub(crate) const F_LAZY: u32 = 4;
/// Kind-specific. Array: `length` is not writable. Env: a variable
/// environment (function, script or eval). Function: has been used as a
/// constructor's `prototype` source (unused so far).
pub(crate) const F_K1: u32 = 8;
/// Kind-specific. Env: bindings may be added by a sloppy direct eval.
pub(crate) const F_K2: u32 = 16;

const KIND_BITS: u32 = 6;
const CLASS_SHIFT: u32 = 6;
const CLASS_BITS: u32 = 5;
const FLAG_SHIFT: u32 = 11;
const GEN_SHIFT: u32 = 16;

/// One object. 16 bytes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ObjRec {
    /// Shape id; for a free record, the next free record.
    pub shape: u32,
    /// Offset of the slot block in the slot store (capacity by `class`).
    pub slots: u32,
    /// Offset of the dense element block (0: none), or, with `F_SPARSE`,
    /// the index of a sparse table.
    pub elems: u32,
    meta: u32,
}

const _: () = assert!(std::mem::size_of::<ObjRec>() == 16);

impl ObjRec {
    #[inline]
    pub(crate) fn kind(&self) -> Kind {
        Kind::from_bits(self.meta & ((1 << KIND_BITS) - 1))
    }

    #[inline]
    pub(crate) fn kind_bits(&self) -> u32 {
        self.meta & ((1 << KIND_BITS) - 1)
    }

    /// Size class of the slot block.
    #[inline]
    pub(crate) fn class(&self) -> u8 {
        ((self.meta >> CLASS_SHIFT) & ((1 << CLASS_BITS) - 1)) as u8
    }

    #[inline]
    fn set_class(&mut self, class: u8) {
        let mask = ((1 << CLASS_BITS) - 1) << CLASS_SHIFT;
        self.meta = (self.meta & !mask) | (u32::from(class) << CLASS_SHIFT);
    }

    /// The kind, as an inline cache compares it (`vm::ic`): 64 or more
    /// for a record whose properties are not all made yet (`F_LAZY`),
    /// which no cache entry matches.
    #[inline]
    pub(crate) fn ic_kind(&self) -> u32 {
        self.meta & (((1 << KIND_BITS) - 1) | (F_LAZY << FLAG_SHIFT))
    }

    #[inline]
    pub(crate) fn has(&self, flag: u32) -> bool {
        self.meta & (flag << FLAG_SHIFT) != 0
    }

    #[inline]
    pub(crate) fn set_flag(&mut self, flag: u32) {
        self.meta |= flag << FLAG_SHIFT;
    }

    #[inline]
    pub(crate) fn clear_flag(&mut self, flag: u32) {
        self.meta &= !(flag << FLAG_SHIFT);
    }

    #[inline]
    pub(crate) fn generation(&self) -> u16 {
        (self.meta >> GEN_SHIFT) as u16
    }

    /// An ordinary object with dense or no elements and nothing lazy: the
    /// fast paths apply.
    #[inline]
    pub(crate) fn is_plain(&self) -> bool {
        self.meta & (((1 << KIND_BITS) - 1) | ((F_SPARSE | F_LAZY) << FLAG_SHIFT))
            == Kind::Ordinary as u32
    }
}

/// Number of slots in a block of the given size class.
#[inline]
pub(crate) fn class_capacity(class: u8) -> usize {
    if class == 0 { 0 } else { 1usize << (class - 1) }
}

/// The smallest size class that holds `n` slots.
#[inline]
pub(crate) fn class_for(n: usize) -> u8 {
    if n == 0 {
        0
    } else {
        (usize::BITS - (n - 1).leading_zeros()) as u8 + 1
    }
}

/// Largest size class: 2^30 slots, 8 GiB, far above any heap limit.
const MAX_CLASS: u8 = 31;

/// The store of slot blocks.
pub(crate) struct SlotStore {
    pub(crate) data: Vec<Value>,
    /// Head of the free list of each size class (0: empty). A free block
    /// keeps the offset of the next one in its first slot.
    free: [u32; 32],
    /// Slots on the free lists.
    pub(crate) free_slots: usize,
    /// An incremental collection is marking (`Heap::marking`): every value
    /// stored is kept in `shaded` for it to mark (the write barrier).
    pub(crate) marking: bool,
    pub(crate) shaded: Vec<Value>,
}

impl SlotStore {
    fn new() -> SlotStore {
        SlotStore {
            // Offset 0 means "no block".
            data: vec![Value::UNDEFINED],
            free: [0; 32],
            free_slots: 0,
            marking: false,
            shaded: Vec::new(),
        }
    }

    /// A block of the class, every slot `fill`. `None` when the store cannot
    /// grow.
    fn alloc(&mut self, class: u8, fill: Value) -> Option<u32> {
        if class == 0 {
            return Some(0);
        }
        let cap = class_capacity(class);
        let head = self.free[class as usize & 31];
        if head != 0 {
            let at = head as usize;
            let next = self.data.get(at).and_then(|v| v.as_raw()).unwrap_or(0);
            self.free[class as usize & 31] = next;
            self.free_slots = self.free_slots.saturating_sub(cap);
            if let Some(block) = self.data.get_mut(at..at + cap) {
                block.fill(fill);
            }
            return Some(head);
        }
        let at = self.data.len();
        if class > MAX_CLASS || at + cap > u32::MAX as usize {
            return None;
        }
        if self.data.try_reserve(cap).is_err() {
            return None;
        }
        self.data.resize(at + cap, fill);
        Some(at as u32)
    }

    fn free(&mut self, offset: u32, class: u8) {
        if class == 0 || offset == 0 {
            return;
        }
        let head = self.free[class as usize & 31];
        if let Some(first) = self.data.get_mut(offset as usize) {
            *first = Value::raw(head);
            self.free[class as usize & 31] = offset;
            self.free_slots += class_capacity(class);
        }
    }

    #[inline]
    pub(crate) fn get(&self, offset: u32, index: usize) -> Value {
        self.data
            .get(offset as usize + index)
            .copied()
            .unwrap_or(Value::UNDEFINED)
    }

    #[inline]
    pub(crate) fn set(&mut self, offset: u32, index: usize, value: Value) {
        if self.marking {
            self.shade(value);
        }
        if let Some(slot) = self.data.get_mut(offset as usize + index) {
            *slot = value;
        }
    }

    #[cold]
    #[inline(never)]
    fn shade(&mut self, value: Value) {
        if value.is_cell() {
            self.shaded.push(value);
        }
    }
}

#[inline]
fn block_parts(b: u64) -> (u32, usize, bool) {
    ((b >> 32) as u32, ((b & 0xFFFF_FFFF) >> 1) as usize, b & 1 != 0)
}

/// An element outside the dense block: its value (for an accessor, a
/// reference to a [`Kind::Pair`]) and its attributes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SparseProp {
    pub value: Value,
    pub attrs: u8,
}

/// Elements kept as an ordered map: mostly holes, or with attributes.
#[derive(Default)]
pub(crate) struct SparseElems {
    pub map: BTreeMap<u32, SparseProp>,
    /// `length` of the array that owns the table (unused otherwise).
    pub length: u32,
}

pub(crate) struct SymRec {
    /// The description: a string, or undefined.
    pub description: Value,
    pub generation: u16,
    pub live: bool,
    /// True iff this symbol is in the GlobalSymbolRegistry (`Symbol.for`).
    /// Registered symbols cannot be held weakly (`CanBeHeldWeakly` is false).
    pub registered: bool,
}

pub(crate) struct BigRec {
    pub value: BigInt,
    pub generation: u16,
    pub live: bool,
}

pub(crate) fn bigint_rec_bytes(value: &BigInt) -> usize {
    32 + value.bit_len().div_ceil(64) * 8
}

/// The well-known symbols, at fixed indices in every agent.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
pub enum WellKnown {
    Iterator = 1,
    AsyncIterator,
    HasInstance,
    IsConcatSpreadable,
    Match,
    MatchAll,
    Replace,
    Search,
    Species,
    Split,
    ToPrimitive,
    ToStringTag,
    Unscopables,
    Dispose,
    AsyncDispose,
}

pub(crate) const WELL_KNOWN_SYMBOLS: [(WellKnown, &str); 15] = [
    (WellKnown::Iterator, "Symbol.iterator"),
    (WellKnown::AsyncIterator, "Symbol.asyncIterator"),
    (WellKnown::HasInstance, "Symbol.hasInstance"),
    (WellKnown::IsConcatSpreadable, "Symbol.isConcatSpreadable"),
    (WellKnown::Match, "Symbol.match"),
    (WellKnown::MatchAll, "Symbol.matchAll"),
    (WellKnown::Replace, "Symbol.replace"),
    (WellKnown::Search, "Symbol.search"),
    (WellKnown::Species, "Symbol.species"),
    (WellKnown::Split, "Symbol.split"),
    (WellKnown::ToPrimitive, "Symbol.toPrimitive"),
    (WellKnown::ToStringTag, "Symbol.toStringTag"),
    (WellKnown::Unscopables, "Symbol.unscopables"),
    (WellKnown::Dispose, "Symbol.dispose"),
    (WellKnown::AsyncDispose, "Symbol.asyncDispose"),
];

impl WellKnown {
    /// The symbol itself. Well-known symbols are never collected, so their
    /// generation stays 0.
    #[inline]
    pub fn symbol(self) -> SymRef {
        SymRef::new(self as u32, 0)
    }

    #[inline]
    pub fn key(self) -> PropKey {
        PropKey::Key(Key::symbol(self as u32))
    }
}

/// A property key that is not an array index: an interned string or a
/// symbol, as one integer. Equal keys are equal integers.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Key(pub(crate) u32);

const KEY_SYMBOL: u32 = 1 << 31;

impl Key {
    /// The key of the interned string with this record index.
    #[inline]
    pub(crate) const fn atom(index: u32) -> Key {
        Key(index)
    }

    #[inline]
    pub(crate) const fn symbol(index: u32) -> Key {
        Key(index | KEY_SYMBOL)
    }

    #[inline]
    pub fn is_symbol(self) -> bool {
        self.0 & KEY_SYMBOL != 0
    }

    /// Index of the string record or symbol record.
    #[inline]
    pub(crate) fn index(self) -> u32 {
        self.0 & !KEY_SYMBOL
    }
}

/// A property key (6.1.7): an array index, or a string or symbol.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PropKey {
    /// An array index: an integer from 0 to 2^32 - 2.
    Index(u32),
    Key(Key),
}

/// Bytes charged for one record of each table, for the heap accounting.
const OBJECT_BYTES: usize = 16;
/// What one entry of a sparse table is counted as (a B-tree entry: key,
/// value, attributes, and the tree's share).
const SPARSE_ENTRY_BYTES: usize = 32;
const STRING_BYTES: usize = 40;
const SHAPE_BYTES: usize = 72;

pub(crate) struct Heap {
    pub(crate) objects: objtable::ObjTable,
    obj_free: u32,
    /// Generation of records pushed anew (see `StringTable`'s field of the
    /// same name): bumped whenever free records are cut off the end.
    obj_fresh_generation: u16,
    pub(crate) slots: SlotStore,
    pub(crate) sparse: Vec<SparseElems>,
    sparse_free: Vec<u32>,
    /// Bytes of the entries of the sparse tables: counted exactly at every
    /// collection, and charged per entry added in between.
    pub(crate) sparse_bytes: usize,
    pub(crate) regexps: Vec<Option<Arc<feather_regexp::Regex>>>,
    regexps_free: Vec<u32>,
    pub(crate) strings: StringTable,
    pub(crate) symbols: Vec<SymRec>,
    sym_free: Vec<u32>,
    pub(crate) bigints: Vec<BigRec>,
    pub(crate) bigint_free: Vec<u32>,
    pub(crate) bigint_bytes: usize,
    pub(crate) shapes: ShapeTable,
    /// Per-object `[[PrivateElements]]`, keyed by object index.
    pub(crate) private_elements: shape::IntMap<u32, Vec<(ObjRef, Value)>>,
    /// The frames an error object was made in (by object index), for
    /// `Error.prototype.stack`; they keep their scripts alive.
    pub(crate) error_stacks: shape::IntMap<u32, Box<[StackFrame]>>,
    pub(crate) stack_bytes: usize,
    pub(crate) private_bytes: usize,
    pub(crate) generators: Vec<Option<GeneratorData>>,
    generators_free: Vec<u32>,
    pub(crate) generator_bytes: usize,
    pub(crate) maps: Vec<Option<collection::MapData>>,
    maps_free: Vec<u32>,
    pub(crate) sets: Vec<Option<collection::SetData>>,
    sets_free: Vec<u32>,
    pub(crate) weak_maps: Vec<Option<collection::WeakMapData>>,
    weak_maps_free: Vec<u32>,
    pub(crate) weak_sets: Vec<Option<collection::WeakSetData>>,
    weak_sets_free: Vec<u32>,
    pub(crate) collection_bytes: usize,
    /// `WeakRef` targets (`heap::weak`).
    pub(crate) weak_refs: Vec<Value>,
    weak_refs_free: Vec<u32>,
    /// `FinalizationRegistry` cells.
    pub(crate) registries: Vec<Option<weak::Registry>>,
    registries_free: Vec<u32>,
    pub(crate) weak_bytes: usize,
    /// The bytes of array buffers (`buffer.rs`).
    pub(crate) buffers: Vec<Option<buffer::BufferData>>,
    buffers_free: Vec<u32>,
    pub(crate) buffer_bytes: usize,
    /// The Rust state of `Intl` objects (`intl.rs`).
    pub(crate) intl: Vec<Option<intl::IntlState>>,
    intl_free: Vec<u32>,
    pub(crate) intl_bytes: usize,
    /// Bytes of the agent's job queue (`vm::jobs`), which lives outside the
    /// heap but counts against its limit.
    pub(crate) job_bytes: usize,

    /// Bytes allocated since the last collection.
    pub(crate) since_gc: usize,
    /// Collect when `since_gc` passes this.
    pub(crate) threshold: usize,
    /// A collection is wanted at the next safepoint.
    pub(crate) gc_pending: bool,
    /// Changes whenever a property is removed, a property's attributes
    /// change or a binding is added to an environment: the events that
    /// can make a remembered global lookup wrong (`vm::GlobalCache`).
    /// 0: used up, nothing is remembered any more.
    pub(crate) epoch: u32,
    /// Collect at every safepoint.
    pub(crate) stress: bool,
    /// Some realm is disposed: marking a native function marks its realm.
    pub(crate) track_realms: bool,
    /// An incremental collection is under way (`gc.rs`, "incremental
    /// marking"): between its slices the program runs, and whatever it
    /// stores into the heap is marked too (the write barrier: `shade`,
    /// `retrace`, `SlotStore::set`), so that nothing it links to a record
    /// already traced is lost.
    pub(crate) marking: bool,
    /// Under stress, collections are tiny slices of incremental marking.
    pub(crate) stress_incremental: bool,
    /// The sweep gives back every page of records with none live (a
    /// collection the host asked for); otherwise only those the program
    /// did not allocate into since the last collection.
    pub(crate) give_back: bool,
    /// The lowest object record still on the free list when the sweep
    /// began (or the table's end): allocation since the last collection
    /// used the records below it.
    obj_reach: usize,
    /// Soft limit on the heap's size in bytes: checked at safepoints, after
    /// a collection.
    pub(crate) limit: usize,
    /// Why the heap is poisoned, if it is.
    poison: Cell<Option<&'static str>>,
    /// Number of collections so far.
    pub(crate) collections: u64,

    pub(crate) marks: gc::Marks,
}

/// The object record every poisoned operation lands on.
const DUMMY: usize = 0;

impl Heap {
    pub(crate) fn new(limit: usize) -> Heap {
        let mut heap = Heap {
            objects: objtable::ObjTable::new(),
            obj_free: 0,
            obj_fresh_generation: 0,
            slots: SlotStore::new(),
            sparse: Vec::new(),
            sparse_free: Vec::new(),
            sparse_bytes: 0,
            regexps: Vec::new(),
            regexps_free: Vec::new(),
            strings: StringTable::new(),
            symbols: Vec::new(),
            sym_free: Vec::new(),
            bigints: vec![BigRec {
                value: BigInt::zero(),
                generation: 0,
                live: false,
            }],
            bigint_free: Vec::new(),
            bigint_bytes: 0,
            shapes: ShapeTable::new(),
            private_elements: shape::IntMap::default(),
            error_stacks: shape::IntMap::default(),
            stack_bytes: 0,
            private_bytes: 0,
            generators: Vec::new(),
            generators_free: Vec::new(),
            generator_bytes: 0,
            maps: Vec::new(),
            maps_free: Vec::new(),
            sets: Vec::new(),
            sets_free: Vec::new(),
            weak_maps: Vec::new(),
            weak_maps_free: Vec::new(),
            weak_sets: Vec::new(),
            weak_sets_free: Vec::new(),
            collection_bytes: 0,
            weak_refs: Vec::new(),
            weak_refs_free: Vec::new(),
            registries: Vec::new(),
            registries_free: Vec::new(),
            weak_bytes: 0,
            buffers: Vec::new(),
            buffers_free: Vec::new(),
            buffer_bytes: 0,
            intl: Vec::new(),
            intl_free: Vec::new(),
            intl_bytes: 0,
            job_bytes: 0,
            since_gc: 0,
            threshold: 1 << 20,
            gc_pending: false,
            epoch: 1,
            stress: false,
            track_realms: false,
            marking: false,
            stress_incremental: false,
            give_back: false,
            obj_reach: 0,
            limit,
            poison: Cell::new(None),
            collections: 0,
            marks: gc::Marks::default(),
        };
        // Record 0: the dummy. Ordinary, null prototype, never collected.
        let shape = heap.shapes.root(Value::NULL, 0);
        let dummy = ObjRec {
            shape,
            slots: 0,
            elems: 0,
            meta: Kind::Ordinary as u32,
        };
        if !heap.objects.push(dummy) {
            heap.set_poison("out of memory");
        }
        // Symbol 0 is unused, so that a symbol key is never 0.
        heap.symbols.push(SymRec {
            description: Value::UNDEFINED,
            generation: 0,
            live: true,
            registered: false,
        });
        for (which, name) in WELL_KNOWN_SYMBOLS {
            let description = heap.strings.intern_str(name);
            // These symbols are never swept, so their names must stay.
            heap.strings.set_permanent(description);
            let index = heap.symbols.len() as u32;
            debug_assert_eq!(index, which as u32);
            heap.symbols.push(SymRec {
                description: Value::string(heap.strings.atom_ref(description)),
                generation: 0,
                live: true,
                registered: false,
            });
        }
        heap
    }

    // ----- failure -----

    /// Marks the heap unusable: the script will be terminated.
    #[cold]
    pub(crate) fn set_poison(&self, why: &'static str) {
        if self.poison.get().is_none() {
            self.poison.set(Some(why));
        }
    }

    #[inline]
    pub(crate) fn poison(&self) -> Option<&'static str> {
        self.poison.get()
    }

    pub(crate) fn clear_poison(&self) {
        self.poison.set(None);
    }

    /// Bytes the heap holds: live data and garbage not yet collected.
    pub(crate) fn bytes(&self) -> usize {
        self.objects.resident_records() * OBJECT_BYTES
            + self.objects.directory_bytes()
            + self.slots.data.len() * 8
            + self.strings.bytes()
            + self.strings.resident_records() * STRING_BYTES
            + self.shapes.len() * SHAPE_BYTES
            + self.sparse.len() * 48
            + self.sparse_bytes
            + self.regexps.len() * 64
            + self.bigint_bytes
            + self.private_bytes
            + self.generator_bytes
            + self.collection_bytes
            + self.weak_bytes
            + self.stack_bytes
            + self.buffer_bytes
            + self.intl_bytes
            + self.job_bytes
    }

    /// What `bytes` is made of, one `name bytes` pair per line.
    pub(crate) fn report(&self) -> String {
        let parts = [
            (
                "object records",
                self.objects.resident_records() * OBJECT_BYTES + self.objects.directory_bytes(),
            ),
            ("slots", self.slots.data.len() * 8),
            ("  of which free", self.slots.free_slots * 8),
            ("string data", self.strings.bytes()),
            ("string records", self.strings.resident_records() * STRING_BYTES),
            ("shapes", self.shapes.len() * SHAPE_BYTES),
            ("sparse tables", self.sparse.len() * 48 + self.sparse_bytes),
            ("regexps", self.regexps.len() * 64),
            ("bigints", self.bigint_bytes),
            ("private elements", self.private_bytes),
            ("generators", self.generator_bytes),
            ("collections", self.collection_bytes),
            ("buffers", self.buffer_bytes),
            ("intl", self.intl_bytes),
            ("jobs", self.job_bytes),
        ];
        let mut out = String::new();
        for (name, bytes) in parts {
            out.push_str(&format!("{name} {bytes}
"));
        }
        out
    }

    /// Bytes of the heap's own free lists (reusable without growing).
    pub(crate) fn free_bytes(&self) -> usize {
        self.slots.free_slots * 8
    }

    #[inline]
    pub(crate) fn charge(&mut self, bytes: usize) {
        self.since_gc += bytes;
        if self.since_gc > self.threshold || self.stress {
            self.gc_pending = true;
        }
    }

    /// Refuses growth far beyond the limit. Between safepoints the heap may
    /// run past its limit by a quarter; beyond that the script is stopped.
    fn may_grow(&self, bytes: usize) -> bool {
        let hard = self.limit.saturating_add(self.limit / 4);
        if self.bytes().saturating_add(bytes) > hard.saturating_add(self.free_bytes()) {
            self.set_poison("heap limit exceeded");
            return false;
        }
        true
    }

    /// Has the heap grown past what it may reach between two collections?
    pub(crate) fn past_hard_limit(&self) -> bool {
        let hard = self.limit.saturating_add(self.limit / 4);
        self.bytes() > hard.saturating_add(self.free_bytes())
    }

    /// Accounts `bytes` held outside the heap's tables for the heap (the
    /// job queue). False, with the heap poisoned, when that is beyond the
    /// limit.
    pub(crate) fn reserve_outside(&mut self, bytes: usize) -> bool {
        if !self.may_grow(bytes) {
            return false;
        }
        self.charge(bytes);
        true
    }

    // ----- object records -----

    /// Index of the record `r` names, or of the dummy record if `r` is
    /// stale.
    #[inline]
    pub(crate) fn idx(&self, r: ObjRef) -> usize {
        match self.objects.get(r.index as usize) {
            Some(rec) if rec.generation() == r.generation && rec.kind_bits() != 0 => {
                r.index as usize
            }
            _ => self.stale(),
        }
    }

    #[cold]
    fn stale(&self) -> usize {
        self.set_poison("internal error: stale object reference");
        DUMMY
    }

    #[inline]
    pub(crate) fn rec(&self, r: ObjRef) -> &ObjRec {
        &self.objects[self.idx(r)]
    }

    #[inline]
    pub(crate) fn rec_mut(&mut self, r: ObjRef) -> &mut ObjRec {
        let i = self.idx(r);
        &mut self.objects[i]
    }

    #[inline]
    pub(crate) fn kind(&self, r: ObjRef) -> Kind {
        self.rec(r).kind()
    }

    /// A new object of `kind` with `shape` and room for `nslots` slots, all
    /// undefined.
    pub(crate) fn alloc_object(&mut self, kind: Kind, shape: u32, nslots: usize) -> ObjRef {
        let class = class_for(nslots);
        let bytes = OBJECT_BYTES + class_capacity(class) * 8;
        if !self.may_grow(bytes) {
            return ObjRef::new(0, 0);
        }
        let Some(slots) = self.slots.alloc(class, Value::UNDEFINED) else {
            self.set_poison("out of memory");
            return ObjRef::new(0, 0);
        };
        self.charge(bytes);
        let index = if self.obj_free != 0 {
            let index = self.obj_free;
            self.obj_free = self.objects[index as usize].shape;
            index
        } else {
            match self.new_record() {
                Some(index) => index,
                None => {
                    self.slots.free(slots, class);
                    self.set_poison("out of memory");
                    return ObjRef::new(0, 0);
                }
            }
        };
        let rec = &mut self.objects[index as usize];
        let generation = rec.generation();
        rec.shape = shape;
        rec.slots = slots;
        rec.elems = 0;
        rec.meta = (u32::from(generation) << GEN_SHIFT) | kind as u32;
        rec.set_class(class);
        ObjRef::new(index, generation)
    }

    /// A record for a new object when the free list is empty: one of a
    /// page given back, made present again, or one pushed at the end.
    #[inline(never)]
    fn new_record(&mut self) -> Option<u32> {
        if self.objects.has_absent_page() {
            self.restore_object_page();
            if self.obj_free != 0 {
                let index = self.obj_free;
                self.obj_free = self.objects[index as usize].shape;
                return Some(index);
            }
        }
        let fresh = ObjRec {
            shape: 0,
            slots: 0,
            elems: 0,
            meta: u32::from(self.obj_fresh_generation) << GEN_SHIFT,
        };
        if !self.objects.can_push() || !self.objects.push(fresh) {
            return None;
        }
        Some((self.objects.len() - 1) as u32)
    }

    /// Makes the lowest page of records given back present again and puts
    /// its records on the free list, lowest first.
    #[cold]
    fn restore_object_page(&mut self) {
        let Some(page) = self.objects.first_absent_page() else {
            return;
        };
        if !self.objects.restore(page) {
            return;
        }
        let start = (page << objtable::PAGE_BITS).max(1);
        let end = ((page + 1) << objtable::PAGE_BITS).min(self.objects.len());
        for index in (start..end).rev() {
            self.objects[index].shape = self.obj_free;
            self.obj_free = index as u32;
        }
    }

    /// Frees the record at `index` and everything it owns. Collector only.
    pub(crate) fn free_object(&mut self, index: usize) {
        let rec = self.objects[index];
        if rec.kind() == Kind::RegExp
            && let Some(id) = self.slots.get(rec.slots, 0).as_raw()
            && let Some(slot) = self.regexps.get_mut(id as usize)
            && slot.is_some()
        {
            *slot = None;
            self.regexps_free.push(id);
        }
        if rec.kind() == Kind::Generator
            && let Some(id) = self.slots.get(rec.slots, 0).as_raw()
            && let Some(slot) = self.generators.get_mut(id as usize)
            && let Some(g) = slot.take()
        {
            self.generator_bytes = self
                .generator_bytes
                .saturating_sub(GENERATOR_BASE_BYTES + g.regs.capacity() * 8);
            self.generators_free.push(id);
        }
        if matches!(
            rec.kind(),
            Kind::Map | Kind::Set | Kind::WeakMap | Kind::WeakSet
        ) {
            self.free_collection_object(rec.kind(), rec.slots);
        }
        if rec.kind() == Kind::ArrayBuffer {
            self.free_buffer(rec.slots);
        }
        if rec.kind() == Kind::Intl {
            self.free_intl(rec.slots);
        }
        if matches!(rec.kind(), Kind::WeakRef | Kind::FinalizationRegistry) {
            self.free_weak_object(rec.kind(), rec.slots);
        }
        if rec.kind() == Kind::Error
            && !self.error_stacks.is_empty()
            && let Some(frames) = self.error_stacks.remove(&(index as u32))
        {
            self.stack_bytes = self.stack_bytes.saturating_sub(stack_bytes(frames.len()));
        }
        self.slots.free(rec.slots, rec.class());
        if rec.has(F_SPARSE) {
            if let Some(table) = self.sparse.get_mut(rec.elems as usize) {
                *table = SparseElems::default();
                self.sparse_free.push(rec.elems);
            }
        } else if rec.elems != 0 {
            let (_, class) = self.dense_header(rec.elems);
            self.slots.free(rec.elems, class);
        }
        if !self.private_elements.is_empty()
            && let Some(entries) = self.private_elements.remove(&(index as u32))
        {
            self.private_bytes = self
                .private_bytes
                .saturating_sub(32 + entries.capacity() * 16);
        }
        let rec = &mut self.objects[index];
        rec.meta = u32::from(rec.generation().wrapping_add(1)) << GEN_SHIFT;
        rec.shape = self.obj_free;
        rec.slots = 0;
        rec.elems = 0;
        self.obj_free = index as u32;
    }

    /// Stores a compiled regex in the heap table and returns its id.
    pub(crate) fn alloc_regexp(&mut self, regex: Arc<feather_regexp::Regex>) -> u32 {
        self.charge(64);
        if let Some(id) = self.regexps_free.pop() {
            self.regexps[id as usize] = Some(regex);
            id
        } else {
            let id = self.regexps.len() as u32;
            self.regexps.push(Some(regex));
            id
        }
    }

    pub(crate) fn get_regexp(&self, id: u32) -> Option<Arc<feather_regexp::Regex>> {
        self.regexps.get(id as usize).and_then(|r| r.clone())
    }

    pub(crate) fn set_regexp(&mut self, id: u32, regex: Arc<feather_regexp::Regex>) {
        if let Some(slot) = self.regexps.get_mut(id as usize) {
            *slot = Some(regex);
        }
    }

    // ----- generators -----

    /// Allocates a `Kind::Generator` object with `nslots` internal slots
    /// and its side-table [`GeneratorData`] (slot 0 is the side-table id;
    /// the suspended frame of an async function keeps its promise in slot
    /// 1, an async generator its queue and state in slots 1 and 2).
    pub(crate) fn alloc_generator_with(
        &mut self,
        proto: Value,
        data: GeneratorData,
        nslots: usize,
    ) -> ObjRef {
        let nslots = nslots.clamp(1, 8);
        let shape = self.shapes.root(proto, nslots as u8);
        let reg_bytes = data.regs.capacity() * 8;
        let extra = GENERATOR_BASE_BYTES + reg_bytes;
        if !self.may_grow(extra) {
            return ObjRef::new(0, 0);
        }
        let obj = self.alloc_object(Kind::Generator, shape, nslots);
        if obj.index == 0 {
            return obj;
        }
        let id = if let Some(id) = self.generators_free.pop() {
            self.generators[id as usize] = Some(data);
            id
        } else {
            if self.generators.len() >= u32::MAX as usize || self.generators.try_reserve(1).is_err()
            {
                self.set_poison("out of memory");
                return ObjRef::new(0, 0);
            }
            let id = self.generators.len() as u32;
            self.generators.push(Some(data));
            id
        };
        self.generator_bytes += extra;
        self.charge(extra);
        self.set_slot(obj, 0, Value::raw(id));
        obj
    }

    #[inline]
    pub(crate) fn generator_id(&self, obj: ObjRef) -> Option<u32> {
        let i = self.idx(obj);
        if self.objects[i].kind() != Kind::Generator {
            return None;
        }
        self.slots.get(self.objects[i].slots, 0).as_raw()
    }

    #[inline]
    pub(crate) fn generator(&self, id: u32) -> Option<&GeneratorData> {
        self.generators.get(id as usize).and_then(|o| o.as_ref())
    }

    #[inline]
    pub(crate) fn generator_mut(&mut self, id: u32) -> Option<&mut GeneratorData> {
        self.shade_generator(id);
        self.generators
            .get_mut(id as usize)
            .and_then(|o| o.as_mut())
    }

    /// Saves `regs` into generator `id`'s register buffer, guarding capacity with `may_grow`/`try_reserve`.
    pub(crate) fn save_generator_regs(&mut self, id: u32, regs: &[Value]) -> bool {
        self.shade_generator(id);
        let old_cap = self
            .generators
            .get(id as usize)
            .and_then(|o| o.as_ref())
            .map_or(0, |g| g.regs.capacity());
        if regs.len() > old_cap {
            let need = (regs.len() - old_cap) * 8;
            if !self.may_grow(need) {
                return false;
            }
        }
        let Some(Some(g)) = self.generators.get_mut(id as usize) else {
            return false;
        };
        g.regs.clear();
        if g.regs.capacity() < regs.len() && g.regs.try_reserve(regs.len()).is_err() {
            self.set_poison("out of memory");
            return false;
        }
        g.regs.extend_from_slice(regs);
        let new_cap = g.regs.capacity();
        if new_cap > old_cap {
            let delta = (new_cap - old_cap) * 8;
            self.generator_bytes += delta;
            self.charge(delta);
        }
        true
    }

    /// Transitions a generator to `Completed` and releases its saved frame references and buffer.
    pub(crate) fn complete_generator(&mut self, obj: ObjRef) {
        let Some(id) = self.generator_id(obj) else {
            return;
        };
        let Some(Some(g)) = self.generators.get_mut(id as usize) else {
            return;
        };
        let cap_bytes = g.regs.capacity() * 8;
        g.state = GenState::Completed;
        g.env = Value::UNDEFINED;
        g.callee = Value::UNDEFINED;
        g.new_target = Value::UNDEFINED;
        g.args = Value::UNDEFINED;
        g.this = Value::UNDEFINED;
        g.regs = Vec::new();
        self.generator_bytes = self.generator_bytes.saturating_sub(cap_bytes);
    }

    // ----- private elements -----

    pub(crate) fn has_private_element(&self, target: ObjRef, priv_name: ObjRef) -> bool {
        let i = self.idx(target) as u32;
        if i == 0 || self.private_elements.is_empty() {
            return false;
        }
        self.private_elements
            .get(&i)
            .is_some_and(|list| list.iter().any(|&(p, _)| p == priv_name))
    }

    pub(crate) fn get_private_element(&self, target: ObjRef, priv_name: ObjRef) -> Option<Value> {
        let i = self.idx(target) as u32;
        if i == 0 || self.private_elements.is_empty() {
            return None;
        }
        self.private_elements
            .get(&i)
            .and_then(|list| list.iter().find(|&&(p, _)| p == priv_name).map(|&(_, v)| v))
    }

    /// Updates an existing private field's value. Returns `false` if not present.
    pub(crate) fn set_private_element(
        &mut self,
        target: ObjRef,
        priv_name: ObjRef,
        value: Value,
    ) -> bool {
        self.shade(value);
        self.shade(Value::object(priv_name));
        let i = self.idx(target) as u32;
        if i == 0 || self.private_elements.is_empty() {
            return false;
        }
        if let Some(list) = self.private_elements.get_mut(&i)
            && let Some(entry) = list.iter_mut().find(|(p, _)| *p == priv_name)
        {
            entry.1 = value;
            return true;
        }
        false
    }

    /// Adds `(priv_name, value)` to `target.[[PrivateElements]]`.
    /// Returns `false` if `priv_name` is already present on `target`.
    pub(crate) fn add_private_element(
        &mut self,
        target: ObjRef,
        priv_name: ObjRef,
        value: Value,
    ) -> bool {
        self.shade(value);
        self.shade(Value::object(priv_name));
        let i = self.idx(target) as u32;
        if i == 0 {
            return true;
        }
        if let Some(list) = self.private_elements.get(&i) {
            if list.iter().any(|&(p, _)| p == priv_name) {
                return false;
            }
            let old_cap = list.capacity();
            let need_grow = list.len() == old_cap;
            if need_grow && !self.may_grow(old_cap.max(4) * 16) {
                return true;
            }
            let mut delta = 0;
            let mut oom = false;
            if let Some(list) = self.private_elements.get_mut(&i) {
                if need_grow {
                    if list.try_reserve(1).is_err() {
                        oom = true;
                    } else {
                        delta = (list.capacity() - old_cap) * 16;
                    }
                }
                if !oom {
                    list.push((priv_name, value));
                }
            }
            if oom {
                self.set_poison("out of memory");
            } else if delta > 0 {
                self.private_bytes += delta;
                self.charge(delta);
            }
            return true;
        }
        if !self.may_grow(64) {
            return true;
        }
        let mut list = Vec::new();
        if list.try_reserve(2).is_err() {
            self.set_poison("out of memory");
            return true;
        }
        list.push((priv_name, value));
        let bytes = 32 + list.capacity() * 16;
        self.private_elements.insert(i, list);
        self.private_bytes += bytes;
        self.charge(bytes);
        true
    }

    // ----- slots -----

    #[inline]
    pub(crate) fn slot(&self, r: ObjRef, index: usize) -> Value {
        let rec = self.rec(r);
        if index < class_capacity(rec.class()) {
            self.slots.get(rec.slots, index)
        } else {
            Value::UNDEFINED
        }
    }

    #[inline]
    pub(crate) fn set_slot(&mut self, r: ObjRef, index: usize, value: Value) {
        let i = self.idx(r);
        self.set_slot_at(i, index, value);
    }

    /// Stores into slot `index` of the record at `i`, growing its block.
    pub(crate) fn set_slot_at(&mut self, i: usize, index: usize, value: Value) {
        let rec = self.objects[i];
        if index >= class_capacity(rec.class()) && !self.grow_slots(i, index + 1) {
            return;
        }
        let offset = self.objects[i].slots;
        self.slots.set(offset, index, value);
    }

    /// Makes room for `n` slots in the record at `i`.
    pub(crate) fn grow_slots(&mut self, i: usize, n: usize) -> bool {
        if i == DUMMY {
            return false;
        }
        let rec = self.objects[i];
        let old_cap = class_capacity(rec.class());
        if n <= old_cap {
            return true;
        }
        let class = class_for(n);
        let bytes = class_capacity(class) * 8;
        if !self.may_grow(bytes) {
            return false;
        }
        let Some(new) = self.slots.alloc(class, Value::UNDEFINED) else {
            self.set_poison("out of memory");
            return false;
        };
        self.charge(bytes);
        self.slots.data.copy_within(
            rec.slots as usize..rec.slots as usize + old_cap,
            new as usize,
        );
        self.slots.free(rec.slots, rec.class());
        let rec = &mut self.objects[i];
        rec.slots = new;
        rec.set_class(class);
        true
    }

    // ----- compaction -----

    /// After a sweep: cuts free records off the end of the record table,
    /// gives back the pages of records that hold no live one
    /// (`objtable`), and orders the free list lowest first.
    pub(crate) fn trim_objects(&mut self) {
        let mut end = self.objects.len();
        while end > 1 {
            let page = (end - 1) >> objtable::PAGE_BITS;
            if !self.objects.page_present(page) {
                end = (page << objtable::PAGE_BITS).max(1);
                continue;
            }
            if self.objects[end - 1].kind_bits() != 0 {
                break;
            }
            end -= 1;
        }
        if end < self.objects.len() {
            let highest = self.objects.highest_generation_from(end);
            self.obj_fresh_generation = self.obj_fresh_generation.max(highest).wrapping_add(1);
            self.objects.truncate(end);
        }
        // Pages with no live record are given back, but for the lowest,
        // which allocation fills next: an eighth of the pages in use.
        // The sweep counted the live records of each page.
        let pages = self.objects.page_count();
        let live = std::mem::take(&mut self.marks.page_live);
        if live.len() >= pages {
            let used = live.iter().take(pages).filter(|&&n| n > 0).count();
            // A page below where allocation reached is part of what the
            // program uses in a cycle: it is kept, or the next cycle would
            // only make it present again.
            let reach = if self.give_back { 0 } else { self.obj_reach };
            let empty = (1..pages.saturating_sub(1)).filter(|&page| {
                live[page] == 0
                    && page << objtable::PAGE_BITS >= reach
                    && self.objects.page_present(page)
            });
            let release: Vec<usize> = empty.skip(used / 8).collect();
            self.objects.release_pages(&release);
        }
        self.marks.page_live = live;
        let mut head = 0;
        for page in (0..pages).rev() {
            let Some(count) = self.objects.page(page).map(<[ObjRec]>::len) else {
                continue;
            };
            let base = page << objtable::PAGE_BITS;
            for index in (base.max(1)..base + count).rev() {
                let rec = &mut self.objects[index];
                if rec.kind_bits() == 0 {
                    rec.shape = head;
                    head = index as u32;
                }
            }
        }
        self.obj_free = head;
    }

    /// Slides the live slot blocks together when most of the slot store is
    /// on free lists, so that the store can shrink: a block has exactly one
    /// owner, so moving it means updating one record. Dense element blocks
    /// far larger than their elements are cut down on the way. Collector
    /// only (no offset is held anywhere else across a collection).
    pub(crate) fn compact_slots(&mut self) -> bool {
        let len = self.slots.data.len();
        if self.slots.free_slots < 1 << 12 || self.slots.free_slots * 2 < len {
            return false;
        }
        if self.objects.len() >= 1 << 31 {
            return false;
        }
        // (offset << 32) | (record << 1) | is-elements, sorted by offset.
        // Made and dropped here: compaction is rare, and a scratch vector
        // kept for it would be as large as the live heap's block count.
        let mut blocks: Vec<u64> = Vec::new();
        if blocks.try_reserve(self.objects.len()).is_err() {
            return false;
        }
        for (index, rec) in self.objects.iter_present().skip(1) {
            if rec.kind_bits() == 0 {
                continue;
            }
            if rec.slots != 0 && rec.class() != 0 {
                blocks.push((u64::from(rec.slots) << 32) | ((index as u64) << 1));
            }
            if rec.elems != 0 && !rec.has(F_SPARSE) {
                blocks.push((u64::from(rec.elems) << 32) | ((index as u64) << 1) | 1);
            }
        }
        blocks.sort_unstable();
        // Every block must lie in the store and none may overlap another;
        // if that does not hold, nothing is moved.
        let mut end = 1usize;
        for &b in &blocks {
            let (offset, index, elems) = block_parts(b);
            let cap = if elems {
                class_capacity(self.dense_header(offset).1)
            } else {
                class_capacity(self.objects[index].class())
            };
            if (offset as usize) < end || offset as usize + cap > len {
                return false;
            }
            end = offset as usize + cap;
        }
        let mut cursor = 1usize;
        for &b in &blocks {
            let (offset, index, elems) = block_parts(b);
            let from = offset as usize;
            if elems {
                let (count, class) = self.dense_header(offset);
                let need = class_for(count as usize + 1);
                let new_class = if class_capacity(class) > 4 * class_capacity(need) {
                    need
                } else {
                    class
                };
                let cap = class_capacity(new_class);
                let used = count as usize + 1;
                self.slots.data.copy_within(from..from + used, cursor);
                if let Some(rest) = self.slots.data.get_mut(cursor + used..cursor + cap) {
                    rest.fill(Value::HOLE);
                }
                self.objects[index].elems = cursor as u32;
                self.set_dense_header(cursor as u32, count, new_class);
                cursor += cap;
            } else {
                let cap = class_capacity(self.objects[index].class());
                if from != cursor {
                    self.slots.data.copy_within(from..from + cap, cursor);
                }
                self.objects[index].slots = cursor as u32;
                cursor += cap;
            }
        }
        self.slots.data.truncate(cursor);
        // Room for what may be allocated before the next collection stays.
        let keep = cursor + self.threshold / 8;
        if self.slots.data.capacity() > 2 * keep {
            self.slots.data.shrink_to(keep);
        }
        self.slots.free = [0; 32];
        self.slots.free_slots = 0;
        true
    }

    // ----- dense elements -----
    //
    // A dense block is a header slot, then the elements. The header holds
    // the element count and the block's size class.

    #[inline]
    fn dense_header(&self, offset: u32) -> (u32, u8) {
        let bits = self.slots.get(offset, 0).bits();
        (bits as u32, ((bits >> 32) & 31) as u8)
    }

    #[inline]
    fn set_dense_header(&mut self, offset: u32, len: u32, class: u8) {
        // The class rides in bits 32..37 of an internal raw value.
        let header = Value::from_bits(Value::raw(len).bits() | (u64::from(class) << 32));
        self.slots.set(offset, 0, header);
    }

    /// Number of dense elements (holes included) of the record at `i`.
    #[inline]
    pub(crate) fn dense_len(&self, i: usize) -> u32 {
        let rec = &self.objects[i];
        if rec.elems == 0 || rec.has(F_SPARSE) {
            0
        } else {
            self.dense_header(rec.elems).0
        }
    }

    /// The dense elements of the record at `i`.
    #[inline]
    pub(crate) fn dense(&self, i: usize) -> &[Value] {
        let rec = &self.objects[i];
        if rec.elems == 0 || rec.has(F_SPARSE) {
            return &[];
        }
        let (len, _) = self.dense_header(rec.elems);
        let start = rec.elems as usize + 1;
        self.slots
            .data
            .get(start..start + len as usize)
            .unwrap_or(&[])
    }

    #[inline]
    pub(crate) fn dense_mut(&mut self, i: usize) -> &mut [Value] {
        self.retrace(i);
        let rec = self.objects[i];
        if rec.elems == 0 || rec.has(F_SPARSE) {
            return &mut [];
        }
        let (len, _) = self.dense_header(rec.elems);
        let start = rec.elems as usize + 1;
        self.slots
            .data
            .get_mut(start..start + len as usize)
            .unwrap_or(&mut [])
    }

    /// Element `index` of the dense block, or the hole.
    #[inline]
    pub(crate) fn dense_get(&self, i: usize, index: u32) -> Value {
        let rec = &self.objects[i];
        if rec.elems == 0 || rec.has(F_SPARSE) {
            return Value::HOLE;
        }
        let (len, _) = self.dense_header(rec.elems);
        if index < len {
            self.slots.get(rec.elems, index as usize + 1)
        } else {
            Value::HOLE
        }
    }

    /// May a dense block of `capacity` elements grow to hold `len`? Past a
    /// quarter of a million elements only doubling is allowed, so that
    /// `a[4000000000] = 1` does not allocate the holes.
    #[inline]
    pub(crate) fn dense_growth_ok(capacity: u32, len: u64) -> bool {
        len <= 1 << 18 || len <= u64::from(capacity) * 2 + 16
    }

    /// Element capacity of the dense block of the record at `i`.
    #[inline]
    pub(crate) fn dense_capacity(&self, i: usize) -> u32 {
        let rec = &self.objects[i];
        if rec.elems == 0 || rec.has(F_SPARSE) {
            0
        } else {
            (class_capacity(self.dense_header(rec.elems).1) - 1) as u32
        }
    }

    /// Makes the dense block of the record at `i` hold at least `capacity`
    /// elements. The record must not have sparse elements.
    pub(crate) fn dense_reserve(&mut self, i: usize, capacity: u32) -> bool {
        if i == DUMMY || self.objects[i].has(F_SPARSE) {
            return false;
        }
        let old = self.objects[i].elems;
        let (len, old_class) = if old == 0 {
            (0, 0)
        } else {
            self.dense_header(old)
        };
        if old != 0 && (capacity as usize) < class_capacity(old_class) {
            return true;
        }
        let class = class_for(capacity as usize + 1);
        let bytes = class_capacity(class) * 8;
        if !self.may_grow(bytes) {
            return false;
        }
        let Some(new) = self.slots.alloc(class, Value::HOLE) else {
            self.set_poison("out of memory");
            return false;
        };
        self.charge(bytes);
        if old != 0 {
            let from = old as usize + 1;
            self.slots
                .data
                .copy_within(from..from + len as usize, new as usize + 1);
            self.slots.free(old, old_class);
        }
        self.set_dense_header(new, len, class);
        self.objects[i].elems = new;
        true
    }

    /// Sets the dense element count of the record at `i`: new elements are
    /// holes, dropped ones are forgotten.
    pub(crate) fn dense_set_len(&mut self, i: usize, len: u32) -> bool {
        let old_len = self.dense_len(i);
        if len > old_len {
            if len > self.dense_capacity(i) {
                let doubled = self.dense_capacity(i).saturating_mul(2);
                if !self.dense_reserve(i, len.max(doubled.min(len.saturating_add(1 << 16)))) {
                    return false;
                }
            }
        } else if self.objects[i].elems == 0 {
            return true;
        }
        let offset = self.objects[i].elems;
        let (_, class) = self.dense_header(offset);
        if len < old_len {
            let start = offset as usize + 1;
            if let Some(dropped) = self
                .slots
                .data
                .get_mut(start + len as usize..start + old_len as usize)
            {
                dropped.fill(Value::HOLE);
            }
        }
        self.set_dense_header(offset, len, class);
        true
    }

    /// Stores `value` at `index` of the dense block of the record at `i`,
    /// extending it with holes if needed. The caller has checked
    /// [`Heap::dense_growth_ok`].
    pub(crate) fn dense_set(&mut self, i: usize, index: u32, value: Value) -> bool {
        if index >= self.dense_len(i) && !self.dense_set_len(i, index + 1) {
            return false;
        }
        let offset = self.objects[i].elems;
        self.slots.set(offset, index as usize + 1, value);
        true
    }

    // ----- sparse elements -----

    /// The sparse table of the record at `i`, if its elements are sparse.
    #[inline]
    pub(crate) fn sparse_of(&self, i: usize) -> Option<&SparseElems> {
        let rec = &self.objects[i];
        if rec.has(F_SPARSE) {
            self.sparse.get(rec.elems as usize)
        } else {
            None
        }
    }

    #[inline]
    pub(crate) fn sparse_of_mut(&mut self, i: usize) -> Option<&mut SparseElems> {
        self.retrace(i);
        let rec = self.objects[i];
        if rec.has(F_SPARSE) {
            self.sparse.get_mut(rec.elems as usize)
        } else {
            None
        }
    }

    /// Turns the dense elements of the record at `i` into a sparse table
    /// (every element writable, enumerable and configurable) and returns it.
    pub(crate) fn make_sparse(&mut self, i: usize) -> &mut SparseElems {
        if i != DUMMY && !self.objects[i].has(F_SPARSE) {
            let mut table = SparseElems::default();
            let len = self.dense_len(i);
            table.length = len;
            for (index, value) in self.dense(i).iter().enumerate() {
                if !value.is_hole() {
                    table.map.insert(
                        index as u32,
                        SparseProp {
                            value: *value,
                            attrs: shape::ATTR_DEFAULT,
                        },
                    );
                }
            }
            self.charge(48 + table.map.len() * SPARSE_ENTRY_BYTES);
            self.sparse_bytes += table.map.len() * SPARSE_ENTRY_BYTES;
            let old = self.objects[i].elems;
            if old != 0 {
                let (_, class) = self.dense_header(old);
                self.slots.free(old, class);
            }
            let slot = match self.sparse_free.pop() {
                Some(slot) => {
                    self.sparse[slot as usize] = table;
                    slot
                }
                None => {
                    self.sparse.push(table);
                    (self.sparse.len() - 1) as u32
                }
            };
            let rec = &mut self.objects[i];
            rec.elems = slot;
            rec.set_flag(F_SPARSE);
        }
        if i == DUMMY || self.sparse_of(i).is_none() {
            // The dummy record absorbs writes into a scratch table.
            if self.sparse.is_empty() {
                self.sparse.push(SparseElems::default());
            }
            let last = self.sparse.len() - 1;
            return &mut self.sparse[last];
        }
        let slot = self.objects[i].elems as usize;
        &mut self.sparse[slot]
    }

    /// Charges the accounting for one more sparse element.
    pub(crate) fn charge_sparse_entry(&mut self) {
        self.charge(SPARSE_ENTRY_BYTES);
        self.sparse_bytes += SPARSE_ENTRY_BYTES;
    }

    /// After marking: counts the sparse tables' entries again, and turns
    /// the sparse elements of an array back into a dense block when they
    /// have become dense (at least half of the length present, every one
    /// a plain data element, a length the dense form allows). An array is
    /// made sparse by a write far past its end, and filling it afterwards
    /// (`a = []; a[n - 1] = x; for (...) a[i] = ...`) leaves it dense in
    /// all but form.
    pub(crate) fn densify_sparse(&mut self) {
        let mut entries = 0usize;
        if self.sparse.len() <= self.sparse_free.len() {
            self.sparse_bytes = 0;
            return;
        }
        let mut page = 0;
        let mut range = 0..0;
        loop {
            let Some(index) = range.next() else {
                if page >= self.objects.page_count() {
                    break;
                }
                if let Some((start, end)) = self.objects.page_range(page) {
                    range = start.max(1)..end;
                }
                page += 1;
                continue;
            };
            let rec = self.objects[index];
            if !rec.has(F_SPARSE) {
                continue;
            }
            let Some(table) = self.sparse.get(rec.elems as usize) else {
                continue;
            };
            let count = table.map.len();
            let length = table.length;
            let convert = rec.kind() == Kind::Array
                && rec.meta >> FLAG_SHIFT & ((1 << 5) - 1) == F_SPARSE
                && length <= 1 << 18
                && count * 2 >= length as usize
                && table.map.values().all(|p| p.attrs == shape::ATTR_DEFAULT)
                && table.map.keys().next_back().is_none_or(|&k| k < length);
            if !convert {
                entries += count;
                continue;
            }
            let class = class_for(length as usize + 1);
            let Some(block) = self.slots.alloc(class, Value::HOLE) else {
                entries += count;
                continue;
            };
            let table = std::mem::take(&mut self.sparse[rec.elems as usize]);
            for (&k, p) in &table.map {
                self.slots.set(block, k as usize + 1, p.value);
            }
            self.sparse_free.push(rec.elems);
            let r = &mut self.objects[index];
            r.clear_flag(F_SPARSE);
            r.elems = block;
            self.set_dense_header(block, length, class);
        }
        self.sparse_bytes = entries * SPARSE_ENTRY_BYTES;
    }

    // ----- symbols -----

    pub(crate) fn alloc_symbol(&mut self, description: Value) -> SymRef {
        self.charge(24);
        if let Some(index) = self.sym_free.pop() {
            let rec = &mut self.symbols[index as usize];
            rec.description = description;
            rec.live = true;
            rec.registered = false;
            return SymRef::new(index, rec.generation);
        }
        if self.symbols.len() >= (1 << 31) - 1 {
            self.set_poison("out of memory");
            return WellKnown::Iterator.symbol();
        }
        self.symbols.push(SymRec {
            description,
            generation: 0,
            live: true,
            registered: false,
        });
        SymRef::new((self.symbols.len() - 1) as u32, 0)
    }

    /// Marks a symbol as belonging to the GlobalSymbolRegistry (`Symbol.for`).
    pub(crate) fn set_symbol_registered(&mut self, sym: SymRef) {
        if let Some(rec) = self.symbols.get_mut(sym.index as usize)
            && rec.live
            && rec.generation == sym.generation
        {
            rec.registered = true;
        }
    }

    /// The description of a symbol: a string or undefined.
    pub(crate) fn symbol_description(&self, sym: SymRef) -> Value {
        match self.symbols.get(sym.index as usize) {
            Some(rec) if rec.live && rec.generation == sym.generation => rec.description,
            _ => {
                self.set_poison("internal error: stale symbol reference");
                Value::UNDEFINED
            }
        }
    }

    /// The symbol a key names. The key must be a symbol key.
    pub(crate) fn key_symbol(&self, key: Key) -> SymRef {
        let index = key.index();
        let generation = self.symbols.get(index as usize).map_or(0, |s| s.generation);
        SymRef::new(index, generation)
    }

    /// The string or symbol a key names, as a value.
    pub(crate) fn key_value(&self, key: Key) -> Value {
        if key.is_symbol() {
            Value::symbol(self.key_symbol(key))
        } else {
            Value::string(self.strings.atom_ref(key.index()))
        }
    }

    // ----- bigints -----

    pub(crate) fn alloc_bigint(&mut self, value: BigInt) -> BigRef {
        let bytes = bigint_rec_bytes(&value);
        self.charge(bytes);
        self.bigint_bytes += bytes;
        if let Some(index) = self.bigint_free.pop() {
            let rec = &mut self.bigints[index as usize];
            rec.value = value;
            rec.live = true;
            return BigRef::new(index, rec.generation);
        }
        if self.bigints.len() >= (1 << 31) - 1 {
            self.set_poison("out of memory");
            return BigRef::new(0, 0);
        }
        self.bigints.push(BigRec {
            value,
            generation: 0,
            live: true,
        });
        BigRef::new((self.bigints.len() - 1) as u32, 0)
    }

    pub(crate) fn bigint(&self, r: BigRef) -> &BigInt {
        match self.bigints.get(r.index as usize) {
            Some(rec) if rec.live && rec.generation == r.generation => &rec.value,
            _ => {
                self.set_poison("internal error: stale bigint reference");
                &self.bigints[0].value
            }
        }
    }

    // ----- strings (conveniences over the table) -----

    #[inline]
    pub(crate) fn str_ref_ok(&self, s: StrRef) -> u32 {
        self.strings.check(s, &self.poison)
    }

    /// A new string from text.
    pub(crate) fn alloc_str(&mut self, text: &str) -> StrRef {
        let (r, bytes) = self.strings.alloc_str(text);
        self.charge(bytes);
        r
    }

    /// A new string from UTF-16 code units.
    pub(crate) fn alloc_utf16(&mut self, units: &[u16]) -> StrRef {
        let (r, bytes) = self.strings.alloc_utf16(units);
        self.charge(bytes);
        r
    }

    /// A new string from Latin-1 bytes (one byte per code unit).
    pub(crate) fn alloc_latin1(&mut self, bytes: Vec<u8>) -> StrRef {
        let (r, charged) = self.strings.alloc_latin1(bytes);
        self.charge(charged);
        r
    }

    /// The concatenation of two strings. The caller has checked the length
    /// limit.
    pub(crate) fn concat(&mut self, a: StrRef, b: StrRef) -> StrRef {
        let ia = self.str_ref_ok(a);
        let ib = self.str_ref_ok(b);
        let (r, bytes) = self.strings.concat(ia, ib);
        self.charge(bytes);
        r
    }

    /// The key for a name given as text.
    pub(crate) fn intern_units(&mut self, units: &[u16]) -> Key {
        let before = self.strings.len();
        let atom = self.strings.intern_units(units);
        if self.strings.len() != before {
            self.charge(STRING_BYTES + units.len() * 2);
        }
        Key::atom(atom)
    }

    pub(crate) fn intern_str(&mut self, text: &str) -> Key {
        let before = self.strings.len();
        let atom = self.strings.intern_str(text);
        if self.strings.len() != before {
            self.charge(STRING_BYTES + text.len());
        }
        Key::atom(atom)
    }

    /// The property key a string denotes: an array index if it is the
    /// canonical decimal form of one, otherwise the interned string.
    pub(crate) fn string_key(&mut self, s: StrRef) -> PropKey {
        let index = self.str_ref_ok(s);
        match self.strings.array_index(index) {
            Some(i) => PropKey::Index(i),
            None => PropKey::Key(Key::atom(self.strings.intern(index))),
        }
    }

    /// Length of a string in code units.
    #[inline]
    pub(crate) fn str_len(&self, s: StrRef) -> u32 {
        self.strings.length(self.str_ref_ok(s))
    }

    /// The string as text, lone surrogates replaced by U+FFFD.
    pub(crate) fn str_lossy(&mut self, s: StrRef) -> String {
        let index = self.str_ref_ok(s);
        self.strings.lossy(index)
    }

    /// The code units of a string, copied out.
    pub(crate) fn str_units(&mut self, s: StrRef) -> Vec<u16> {
        let index = self.str_ref_ok(s);
        self.strings.units(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_classes() {
        assert_eq!(class_for(0), 0);
        assert_eq!(class_for(1), 1);
        assert_eq!(class_for(2), 2);
        assert_eq!(class_for(3), 3);
        assert_eq!(class_for(4), 3);
        assert_eq!(class_for(5), 4);
        for n in 0..5000 {
            let class = class_for(n);
            assert!(class_capacity(class) >= n);
            if class > 1 {
                assert!(class_capacity(class - 1) < n);
            }
        }
    }

    #[test]
    fn slot_blocks_are_reused() {
        let mut heap = Heap::new(1 << 30);
        let shape = heap.shapes.root(Value::NULL, 0);
        let a = heap.alloc_object(Kind::Ordinary, shape, 3);
        heap.set_slot(a, 0, Value::int(1));
        heap.set_slot(a, 2, Value::int(3));
        assert_eq!(heap.slot(a, 0), Value::int(1));
        assert_eq!(heap.slot(a, 1), Value::UNDEFINED);
        assert_eq!(heap.slot(a, 2), Value::int(3));
        // Growing keeps the contents.
        heap.set_slot(a, 9, Value::int(10));
        assert_eq!(heap.slot(a, 0), Value::int(1));
        assert_eq!(heap.slot(a, 9), Value::int(10));
        assert_eq!(heap.slot(a, 100), Value::UNDEFINED);
        let before = heap.slots.data.len();
        let ia = heap.idx(a);
        heap.free_object(ia);
        let b = heap.alloc_object(Kind::Ordinary, shape, 9);
        assert_eq!(heap.slots.data.len(), before);
        assert_eq!(b.index, a.index);
        assert_ne!(b.generation, a.generation);
        // A freed block comes back clean.
        assert_eq!(heap.slot(b, 9), Value::UNDEFINED);
        assert_eq!(heap.poison(), None);
        // The old reference is stale and lands on the dummy.
        assert_eq!(heap.idx(a), DUMMY);
        assert!(heap.poison().is_some());
    }

    #[test]
    fn dense_elements() {
        let mut heap = Heap::new(1 << 30);
        let shape = heap.shapes.root(Value::NULL, 0);
        let a = heap.alloc_object(Kind::Array, shape, 0);
        let i = heap.idx(a);
        assert_eq!(heap.dense_len(i), 0);
        assert!(heap.dense_get(i, 0).is_hole());
        for n in 0..100 {
            let at = heap.dense_len(i);
            assert!(heap.dense_set(i, at, Value::int(n)));
        }
        assert_eq!(heap.dense_len(i), 100);
        assert_eq!(heap.dense_get(i, 99), Value::int(99));
        assert!(heap.dense_set(i, 150, Value::TRUE));
        assert_eq!(heap.dense_len(i), 151);
        assert!(heap.dense_get(i, 120).is_hole());
        assert!(heap.dense_set_len(i, 10));
        assert_eq!(heap.dense(i).len(), 10);
        assert!(heap.dense_set_len(i, 20));
        assert!(heap.dense_get(i, 15).is_hole());
        let table = heap.make_sparse(i);
        assert_eq!(table.length, 20);
        assert_eq!(table.map.len(), 10);
        assert_eq!(heap.dense_len(i), 0);
        assert!(heap.sparse_of(i).is_some());
        assert_eq!(heap.poison(), None);
    }

    #[test]
    fn the_limit_poisons_instead_of_growing() {
        let mut heap = Heap::new(64 * 1024);
        let shape = heap.shapes.root(Value::NULL, 0);
        let mut last = ObjRef::new(0, 0);
        for _ in 0..100_000 {
            last = heap.alloc_object(Kind::Ordinary, shape, 4);
            if heap.poison().is_some() {
                break;
            }
        }
        assert_eq!(heap.poison(), Some("heap limit exceeded"));
        assert_eq!(last.index, 0);
        assert!(heap.bytes() < 128 * 1024);
    }
}
