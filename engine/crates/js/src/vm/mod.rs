//! The virtual machine: agents, realms, frames, limits and the collector's
//! roots.
//!
//! An [`Agent`] owns everything one thread of script execution needs: the
//! heap, the register file, the frames, the realms. A [`Cx`] is an agent
//! together with its host for the duration of one call into the engine;
//! every operation that can run script takes a `Cx`.
//!
//! Script-to-script calls do not recurse in Rust: `interp.rs` keeps its
//! own frames. A native function that calls back into script does recurse,
//! and that recursion is bounded by a counter and by the bytes of machine
//! stack used.
//!
//! Garbage is collected only while script code is running, at instruction
//! boundaries (`Cx::safepoint`). Native code that does not call into script
//! therefore never sees a collection; native code that does must keep the
//! values it holds across the call reachable (`Cx::root`).

pub(crate) mod convert;
mod env;
pub(crate) mod host;
mod interp;
pub(crate) mod jobs;
pub(crate) mod module;
pub(crate) mod native;
pub(crate) mod object;
mod proxy;
pub(crate) mod typed;

use crate::builtins;
use crate::bytecode::{Script, ScriptCode};
use crate::heap::shape::{ATTR_CONFIGURABLE, ATTR_HIDDEN, ATTR_WRITABLE};
use crate::heap::{F_K2, Heap, Key, Kind, PropKey};
use crate::value::{ObjRef, Value};
use native::NativeSpec;
use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

pub use crate::heap::gc::{GcStats, GcTime};

/// Why an operation did not produce a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Thrown {
    /// A script exception. Its value is held by the agent until it is
    /// caught or taken with [`Cx::take_exception`].
    Exception,
    /// The script is being stopped (a limit, a feature that is not
    /// implemented). No `catch` or `finally` runs; pass it on.
    Terminate,
}

/// The result of anything that can throw.
pub type JsResult<T> = Result<T, Thrown>;

/// Why a script was stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Termination {
    /// The budget of loop iterations and calls, or the deadline, ran out.
    Budget,
    /// The host asked for a stop.
    Stopped,
    /// The heap limit was exceeded.
    OutOfMemory,
    /// The script used a feature that is not implemented yet.
    Unsupported(String),
    /// The engine found itself in a state it should never be in.
    Internal(String),
}

impl std::fmt::Display for Termination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Termination::Budget => write!(f, "execution budget exhausted"),
            Termination::Stopped => write!(f, "stopped by the host"),
            Termination::OutOfMemory => write!(f, "heap limit exceeded"),
            Termination::Unsupported(what) => write!(f, "not supported yet: {what}"),
            Termination::Internal(what) => write!(f, "internal error: {what}"),
        }
    }
}

/// How a run ended when it did not complete.
#[derive(Clone, Debug)]
pub enum Failure {
    /// An uncaught exception. The value is not rooted.
    Thrown(Value),
    Terminated(Termination),
}

/// The limits of an agent. Exceeding one throws a catchable `RangeError`
/// (stack depth, string length) or stops the script (the others).
#[derive(Clone, Debug)]
pub struct Limits {
    /// Script frames.
    pub max_frames: usize,
    /// Registers in all frames together.
    pub max_registers: usize,
    /// Nested calls from native code back into the interpreter.
    pub max_native_depth: usize,
    /// Bytes of machine stack below the outermost entry into the engine.
    pub max_stack_bytes: usize,
    /// Bytes of heap. Checked when the collector runs; between two
    /// collections the heap may pass it by a quarter.
    pub heap_bytes: usize,
    /// Code units in one string.
    pub max_string_length: u32,
    /// Loop iterations plus calls, for the whole life of the agent or until
    /// [`Agent::set_budget`]. `None`: unlimited.
    pub budget: Option<u64>,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            max_frames: 10_000,
            max_registers: 1_000_000,
            max_native_depth: 400,
            max_stack_bytes: 640 * 1024,
            heap_bytes: 256 << 20,
            max_string_length: 1 << 28,
            budget: None,
        }
    }
}

/// What the engine needs from its embedder. All of it is optional.
pub trait Host: 'static {
    /// For native functions that need the embedder's own state.
    fn as_any(&mut self) -> &mut dyn std::any::Any;

    /// Reports every value the host holds that the collector cannot see.
    fn trace(&mut self, _mark: &mut dyn FnMut(Value)) {}

    /// Called after the engine's own marking has run out of work, again
    /// and again until it marks nothing more: the host may mark values
    /// that are to live only if others are reachable (a DOM wrapper whose
    /// node's tree still has a reachable wrapper, the listeners of a live
    /// wrapper). Like the values of a `WeakMap`, an ephemeron step.
    fn trace_weak(&mut self, _tracer: &mut host::WeakTracer<'_>) {}

    /// Called after every collection, before script runs again: values the
    /// host kept weakly and did not mark may have been freed; the host
    /// forgets them here (`live.is_live(value)`), since a freed record is
    /// reused later.
    fn after_collection(&mut self, _live: &host::Liveness<'_>) {}

    /// HostLoadImportedModule, first half: the key of the module that
    /// `specifier` names, imported by the module whose key is `referrer`
    /// (`None`: from a script). Within a realm the same key is the same
    /// module. `Err`: the message of the TypeError the import fails with.
    fn resolve_module(&mut self, _referrer: Option<&str>, specifier: &str) -> Result<String, String> {
        Err(format!("Cannot load module '{specifier}': this host has no modules"))
    }

    /// The source text of the module `key` (a key from
    /// [`Host::resolve_module`]). `Err`: the message of the TypeError.
    fn fetch_module(&mut self, key: &str) -> Result<String, String> {
        Err(format!("Cannot load module '{key}'"))
    }

    /// HostGetImportMetaProperties: string-valued properties of the
    /// `import.meta` object of the module `key` (a browser gives `url`).
    fn import_meta_properties(&mut self, _key: &str) -> Vec<(String, String)> {
        Vec::new()
    }

    /// Current UTC wall-clock time in milliseconds since the Unix epoch.
    fn now_ms(&self) -> f64 {
        crate::builtins::date::system_now_ms()
    }

    /// Signed local time-zone offset from UTC in milliseconds (`local - utc`)
    /// at UTC instant `utc_ms` (positive east of UTC, negative west of UTC).
    fn timezone_offset_ms(&self, utc_ms: f64) -> f64 {
        crate::builtins::date::system_timezone_offset_ms(utc_ms)
    }

    /// Optional display name for the local time zone at UTC instant `utc_ms`.
    fn timezone_name(&self, utc_ms: f64) -> Option<String> {
        crate::builtins::date::system_timezone_name(utc_ms)
    }
}

/// A host with nothing to say.
pub struct NoHost;

impl Host for NoHost {
    fn as_any(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

macro_rules! names {
    ($($field:ident = $text:literal,)*) => {
        /// Property names the engine itself uses, interned once.
        pub(crate) struct Names { $(pub $field: Key,)* }

        impl Names {
            fn new(heap: &mut Heap) -> Names {
                Names { $($field: permanent(heap, $text),)* }
            }
        }
    };
}

fn permanent(heap: &mut Heap, text: &str) -> Key {
    let key = heap.intern_str(text);
    heap.strings.set_permanent(key.index());
    key
}

names! {
    empty = "",
    length = "length",
    prototype = "prototype",
    constructor = "constructor",
    name = "name",
    message = "message",
    cause = "cause",
    value = "value",
    writable = "writable",
    enumerable = "enumerable",
    configurable = "configurable",
    get = "get",
    set = "set",
    to_string = "toString",
    value_of = "valueOf",
    to_json = "toJSON",
    next = "next",
    done = "done",
    return_ = "return",
    throw_ = "throw",
    callee = "callee",
    arguments = "arguments",
    caller = "caller",
    join = "join",
    undefined = "undefined",
    null = "null",
    true_ = "true",
    false_ = "false",
    object = "object",
    function = "function",
    number = "number",
    string = "string",
    boolean = "boolean",
    symbol = "symbol",
    bigint = "bigint",
    anonymous = "anonymous",
    default = "default",
    proto = "__proto__",
    get_prototype_of = "getPrototypeOf",
    set_prototype_of = "setPrototypeOf",
    is_extensible = "isExtensible",
    prevent_extensions = "preventExtensions",
    get_own_property_descriptor = "getOwnPropertyDescriptor",
    define_property = "defineProperty",
    has = "has",
    delete_property = "deleteProperty",
    own_keys = "ownKeys",
    apply = "apply",
    construct = "construct",
    then = "then",
    resolve = "resolve",
    reject = "reject",
    promise = "promise",
    errors = "errors",
    status = "status",
    reason = "reason",
    fulfilled = "fulfilled",
    rejected = "rejected",
}

macro_rules! intrinsics {
    ($($name:ident,)*) => {
        /// The intrinsic objects of a realm. They are created when first
        /// asked for, a group at a time (`builtins::create`).
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        #[repr(u32)]
        pub enum Intrinsic { $($name,)* Count }

        impl Intrinsic {
            pub(crate) const ALL: &'static [Intrinsic] = &[$(Intrinsic::$name,)*];
        }
    };
}

intrinsics! {
    ObjectPrototype,
    FunctionPrototype,
    Object,
    Function,
    ThrowTypeError,
    Error,
    ErrorPrototype,
    TypeError,
    TypeErrorPrototype,
    RangeError,
    RangeErrorPrototype,
    ReferenceError,
    ReferenceErrorPrototype,
    SyntaxError,
    SyntaxErrorPrototype,
    EvalError,
    EvalErrorPrototype,
    UriError,
    UriErrorPrototype,
    Array,
    ArrayPrototype,
    ArrayProtoValues,
    Iterator,
    IteratorPrototype,
    WrapForValidIteratorPrototype,
    IteratorHelperPrototype,
    ArrayIteratorPrototype,
    ArrayIteratorNext,
    StringIteratorPrototype,
    String,
    StringPrototype,
    Number,
    NumberPrototype,
    BigInt,
    BigIntPrototype,
    Boolean,
    BooleanPrototype,
    Symbol,
    SymbolPrototype,
    Math,
    Json,
    Reflect,
    Eval,
    IsNaN,
    IsFinite,
    ParseInt,
    ParseFloat,
    DecodeUri,
    DecodeUriComponent,
    EncodeUri,
    EncodeUriComponent,
    Escape,
    Unescape,
    RegExp,
    RegExpPrototype,
    RegExpStringIteratorPrototype,
    Date,
    DatePrototype,
    GeneratorFunction,
    GeneratorFunctionPrototype,
    GeneratorPrototype,
    Map,
    MapPrototype,
    MapIteratorPrototype,
    Set,
    SetPrototype,
    SetIteratorPrototype,
    WeakMap,
    WeakMapPrototype,
    WeakSet,
    WeakSetPrototype,
    Proxy,
    Promise,
    PromisePrototype,
    AggregateError,
    AggregateErrorPrototype,
    AsyncFunction,
    AsyncFunctionPrototype,
    AsyncIteratorPrototype,
    AsyncFromSyncIteratorPrototype,
    AsyncGeneratorFunction,
    AsyncGeneratorFunctionPrototype,
    AsyncGeneratorPrototype,
    SuppressedError,
    SuppressedErrorPrototype,
    DisposableStack,
    DisposableStackPrototype,
    AsyncDisposableStack,
    AsyncDisposableStackPrototype,
    ArrayBuffer,
    ArrayBufferPrototype,
    SharedArrayBuffer,
    SharedArrayBufferPrototype,
    DataView,
    DataViewPrototype,
    Atomics,
    TypedArray,
    TypedArrayPrototype,
    Int8Array,
    Int8ArrayPrototype,
    Uint8Array,
    Uint8ArrayPrototype,
    Uint8ClampedArray,
    Uint8ClampedArrayPrototype,
    Int16Array,
    Int16ArrayPrototype,
    Uint16Array,
    Uint16ArrayPrototype,
    Int32Array,
    Int32ArrayPrototype,
    Uint32Array,
    Uint32ArrayPrototype,
    BigInt64Array,
    BigInt64ArrayPrototype,
    BigUint64Array,
    BigUint64ArrayPrototype,
    Float16Array,
    Float16ArrayPrototype,
    Float32Array,
    Float32ArrayPrototype,
    Float64Array,
    Float64ArrayPrototype,
    // The self-hosted steps of `AsyncDisposableStack.prototype.disposeAsync`
    // (`builtins::disposable`), made by its first call.
    AsyncDisposeBody,
    // The handler of module namespace proxies (`vm::module`).
    ModuleNamespaceHandler,
    // The self-hosted body of `Array.fromAsync` (`builtins::array_async`),
    // made by its first call; never created by `builtins::create`.
    ArrayFromAsyncBody,
}

/// Shapes every realm keeps at hand.
#[derive(Clone, Copy, Default)]
pub(crate) struct RealmShapes {
    /// Ordinary object whose prototype is `%Object.prototype%`.
    pub object: u32,
    pub array: u32,
    /// Closure: three internal slots, no properties yet.
    pub closure: u32,
    /// Generator closure: three internal slots, prototype `%GeneratorFunction.prototype%`.
    pub gen_closure: u32,
    /// Async function closure: three internal slots, prototype `%AsyncFunction.prototype%`.
    pub async_closure: u32,
    /// Async generator closure: three internal slots, prototype
    /// `%AsyncGeneratorFunction.prototype%`.
    pub async_gen_closure: u32,
    /// Native function: two internal slots, `length`, `name`.
    pub native: u32,
}

pub(crate) struct Realm {
    pub global: ObjRef,
    /// The declarative part of the global environment: `let`, `const` and
    /// `class` at the top level of scripts.
    pub global_env: ObjRef,
    pub intrinsics: Vec<Value>,
    pub shapes: RealmShapes,
    /// Legacy static properties of `%RegExp%` (a 14-element `Kind::List` of strings).
    pub regexp_legacy: Value,
}

/// A realm of an agent.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RealmId(pub(crate) u32);

/// A compiled script joined to an agent: its names interned, its
/// environment shapes built as they are needed.
pub(crate) struct LinkedScript {
    pub code: Arc<ScriptCode>,
    pub realm: u32,
    pub keys: Arc<[Key]>,
    /// One remembered lookup per name, for the global names of the script.
    pub globals: GlobalCache,
    /// The template objects made so far, by function and site: a tagged
    /// template gives the same object every time it is evaluated.
    pub templates: HashMap<(u32, u32), Value>,
    /// Compiled regular expression literals cached by `(func, site)`.
    pub regexps: HashMap<(u32, u32), Arc<feather_regexp::Regex>>,
    /// Shape of the environment record of each scope of each function
    /// (0: not built yet).
    pub env_shapes: Vec<Vec<u32>>,
    /// The module record of a module's code; `module::NO_MODULE` for a
    /// script, `module::SKIP_MODULE` for indirect eval code.
    pub module: u32,
}

/// Where a global name was last found: one word per name of a script.
///
/// A word is `epoch << 32 | flags | slot`: the name is a data property of
/// the global object, or a binding of the global lexical environment
/// (`GLOBAL_IN_ENV`), in that slot, and may be assigned to
/// (`GLOBAL_WRITABLE`). It holds while the heap's epoch is the one in the
/// word; the slot of a property never changes while the property exists.
/// The words are atomics only so that the table can sit behind an `Arc`
/// next to the code; nothing shares it between threads.
pub(crate) type GlobalCache = Arc<[AtomicU64]>;
pub(crate) const GLOBAL_IN_ENV: u64 = 1 << 31;
pub(crate) const GLOBAL_WRITABLE: u64 = 1 << 30;
pub(crate) const GLOBAL_SLOT: u64 = (1 << 30) - 1;

pub(crate) const FRAME_ENTRY: u32 = 1;
pub(crate) const FRAME_CONSTRUCT: u32 = 2;
/// Derived class constructor frame (`this` starts uninitialized; return rules differ).
pub(crate) const FRAME_DERIVED: u32 = 4;
/// `regs[base - 1]` holds the `Kind::Env` whose slot 1 is the derived constructor's `this`.
pub(crate) const FRAME_THIS_IN_ENV: u32 = 8;

/// One activation of compiled code.
#[derive(Clone, Copy)]
pub(crate) struct Frame {
    pub script: u32,
    pub func: u32,
    pub pc: u32,
    /// Index of register 0. `this` is at `base - 1`, and the result goes
    /// to `base - 2`.
    pub base: u32,
    pub env: Value,
    pub callee: Value,
    pub new_target: Value,
    /// The actual arguments (a list), when the function keeps them.
    pub args: Value,
    pub flags: u32,
    pub realm: u32,
}

/// A value the host keeps alive across runs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Persistent(u32);

/// One thread of execution: heap, stack, realms.
pub struct Agent {
    pub(crate) heap: Heap,
    pub(crate) regs: Vec<Value>,
    /// End of the part of the register file in use.
    pub(crate) top: usize,
    pub(crate) frames: Vec<Frame>,
    /// Stack of currently `Executing` generator objects (innermost last).
    pub(crate) active_generators: Vec<ObjRef>,
    pub(crate) scripts: Vec<Option<LinkedScript>>,
    script_free: Vec<u32>,
    pub(crate) realms: Vec<Realm>,
    /// The current realm.
    pub(crate) realm: u32,
    pub(crate) natives: Vec<&'static NativeSpec>,
    native_ids: HashMap<usize, u32>,
    /// The exception in flight.
    pub(crate) pending: Value,
    /// Values native code keeps alive (`Cx::root`).
    pub(crate) roots: Vec<Value>,
    persistent: Vec<Value>,
    persistent_free: Vec<u32>,
    pub(crate) names: Names,
    pub(crate) limits: Limits,
    /// Loop iterations and calls left before the next slow check.
    pub(crate) budget: i64,
    budget_left: Option<u64>,
    deadline: Option<Instant>,
    stop: Arc<AtomicBool>,
    /// Depth of calls from native code into the interpreter.
    pub(crate) depth: usize,
    stack_base: usize,
    pub(crate) termination: Option<Termination>,
    /// `Symbol.for` registry: key string and symbol.
    pub(crate) symbol_registry: Vec<(Value, Value)>,
    pub(crate) last_gc: GcStats,
    pub(crate) gc_time: GcTime,
    /// State of `Math.random`.
    pub(crate) random_state: u64,
    /// The pending jobs (9.5): promise reactions, thenable resolutions,
    /// async continuations and host microtasks, oldest first.
    pub(crate) jobs: std::collections::VecDeque<jobs::Job>,
    /// The module records, and each by realm and key (the module map).
    pub(crate) modules: Vec<module::ModuleRec>,
    pub(crate) module_map: HashMap<(u32, String), u32>,
    /// Keys only the module records hold (synthetic modules' names).
    pub(crate) module_names: Vec<Key>,
    /// Set by `op::ModuleInit`: the frame record of the instantiated body.
    pub(crate) module_record: Value,
    /// The last `[[AsyncEvaluation]]` order given.
    pub(crate) async_order: u64,
    /// [[CanBlock]]: may `Atomics.wait` suspend this agent?
    pub(crate) can_block: bool,
    /// The waiters of `Atomics.waitAsync` (buffer, byte index, promise),
    /// oldest first; they are collector roots.
    pub(crate) waiters: Vec<(Value, usize, Value)>,
}

/// Budget units between two slow checks.
const BUDGET_CHUNK: u64 = 8192;

/// An approximation of the stack pointer.
#[inline(never)]
pub(crate) fn stack_pointer() -> usize {
    let marker = 0u8;
    std::ptr::addr_of!(marker) as usize
}

impl Agent {
    pub fn new(limits: Limits) -> Agent {
        let mut heap = Heap::new(limits.heap_bytes);
        let names = Names::new(&mut heap);
        let budget_left = limits.budget;
        Agent {
            heap,
            regs: vec![Value::UNDEFINED; 1024],
            top: 0,
            frames: Vec::new(),
            active_generators: Vec::new(),
            scripts: Vec::new(),
            script_free: Vec::new(),
            realms: Vec::new(),
            realm: 0,
            natives: Vec::new(),
            native_ids: HashMap::new(),
            pending: Value::UNDEFINED,
            roots: Vec::new(),
            persistent: Vec::new(),
            persistent_free: Vec::new(),
            names,
            limits,
            budget: 0,
            budget_left,
            deadline: None,
            stop: Arc::new(AtomicBool::new(false)),
            depth: 0,
            stack_base: 0,
            termination: None,
            symbol_registry: Vec::new(),
            last_gc: GcStats::default(),
            gc_time: GcTime::default(),
            random_state: 0,
            jobs: std::collections::VecDeque::new(),
            modules: Vec::new(),
            module_map: HashMap::new(),
            module_names: Vec::new(),
            module_record: Value::UNDEFINED,
            async_order: 0,
            can_block: false,
            waiters: Vec::new(),
        }
    }

    /// Sets [[CanBlock]]: whether `Atomics.wait` may suspend this agent
    /// (false by default, as on a browser's main thread).
    pub fn set_can_block(&mut self, on: bool) {
        self.can_block = on;
    }

    /// The agent with a host, for one series of operations.
    pub fn cx<'a>(&'a mut self, host: &'a mut dyn Host) -> Cx<'a> {
        Cx { agent: self, host }
    }

    /// Sets the budget of loop iterations and calls from now on.
    pub fn set_budget(&mut self, budget: Option<u64>) {
        self.budget_left = budget;
        self.budget = 0;
    }

    /// Scripts are stopped once this moment has passed.
    pub fn set_deadline(&mut self, deadline: Option<Instant>) {
        self.deadline = deadline;
        self.budget = 0;
    }

    /// A flag another thread may set to stop the running script.
    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.stop)
    }

    /// Collects at every instruction boundary that follows an allocation.
    /// Slow; for testing that every root is accounted for.
    pub fn set_gc_stress(&mut self, on: bool) {
        self.heap.stress = on;
        if on {
            self.heap.gc_pending = true;
        }
    }

    /// Bytes of heap in use.
    pub fn heap_bytes(&self) -> usize {
        self.heap.bytes()
    }

    /// Number of collections so far.
    pub fn collections(&self) -> u64 {
        self.heap.collections
    }

    /// Statistics of the last collection.
    pub fn last_gc(&self) -> GcStats {
        self.last_gc
    }

    /// Pauses and the peak size over all collections so far.
    pub fn gc_time(&self) -> GcTime {
        let mut time = self.gc_time;
        time.peak_bytes = time.peak_bytes.max(self.heap.bytes());
        time
    }

    /// The most bytes the heap has held: the larger of its size now and its
    /// size at the start of every collection so far.
    pub fn heap_peak_bytes(&self) -> usize {
        self.gc_time().peak_bytes
    }

    /// Keeps `value` alive until [`Agent::release`].
    pub fn persist(&mut self, value: Value) -> Persistent {
        match self.persistent_free.pop() {
            Some(slot) => {
                self.persistent[slot as usize] = value;
                Persistent(slot)
            }
            None => {
                self.persistent.push(value);
                Persistent((self.persistent.len() - 1) as u32)
            }
        }
    }

    pub fn persistent(&self, handle: Persistent) -> Value {
        self.persistent
            .get(handle.0 as usize)
            .copied()
            .unwrap_or(Value::UNDEFINED)
    }

    pub fn release(&mut self, handle: Persistent) {
        if let Some(slot) = self.persistent.get_mut(handle.0 as usize) {
            *slot = Value::UNDEFINED;
            self.persistent_free.push(handle.0);
        }
    }

    /// The global object of a realm.
    pub fn global(&self, realm: RealmId) -> Value {
        match self.realms.get(realm.0 as usize) {
            Some(r) => Value::object(r.global),
            None => Value::UNDEFINED,
        }
    }

    pub(crate) fn native_id(&mut self, spec: &'static NativeSpec) -> u32 {
        let address = std::ptr::from_ref(spec) as usize;
        if let Some(&id) = self.native_ids.get(&address) {
            return id;
        }
        let id = self.natives.len() as u32;
        self.natives.push(spec);
        self.native_ids.insert(address, id);
        id
    }

    /// Interns a name given as WTF-8.
    pub(crate) fn intern_wtf8(&mut self, bytes: &[u8]) -> Key {
        if let Ok(text) = std::str::from_utf8(bytes) {
            return self.heap.intern_str(text);
        }
        let units = wtf8_to_utf16(bytes);
        self.heap.intern_units(&units)
    }

    /// Joins a compiled script to this agent, for `realm`.
    pub(crate) fn link(&mut self, script: &Script, realm: u32) -> u32 {
        let code = Arc::clone(&script.0);
        let count = code.name_count();
        let mut keys = Vec::with_capacity(count);
        for index in 0..count {
            keys.push(self.intern_wtf8(code.name(index as u32)));
        }
        let env_shapes = code
            .functions
            .iter()
            .map(|f| vec![0u32; f.scopes.len()])
            .collect();
        let globals = (0..count).map(|_| AtomicU64::new(0)).collect();
        let linked = LinkedScript {
            code,
            realm,
            keys: keys.into(),
            globals,
            templates: HashMap::new(),
            regexps: HashMap::new(),
            env_shapes,
            module: module::NO_MODULE,
        };
        match self.script_free.pop() {
            Some(slot) => {
                self.scripts[slot as usize] = Some(linked);
                slot
            }
            None => {
                self.scripts.push(Some(linked));
                (self.scripts.len() - 1) as u32
            }
        }
    }

    /// Makes room for registers up to `end`. False: the stack limit.
    #[inline]
    pub(crate) fn ensure_regs(&mut self, end: usize) -> bool {
        if end <= self.regs.len() {
            return true;
        }
        self.grow_regs(end)
    }

    #[cold]
    fn grow_regs(&mut self, end: usize) -> bool {
        if end > self.limits.max_registers {
            return false;
        }
        let target = (end * 2).min(self.limits.max_registers).max(end);
        self.regs.resize(target, Value::UNDEFINED);
        true
    }
}

/// Decodes WTF-8 (UTF-8 that may contain surrogate code points).
pub(crate) fn wtf8_to_utf16(bytes: &[u8]) -> Vec<u16> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        let (cp, len) = if b < 0x80 {
            (u32::from(b), 1)
        } else if b < 0xE0 {
            (u32::from(b & 0x1F), 2)
        } else if b < 0xF0 {
            (u32::from(b & 0x0F), 3)
        } else {
            (u32::from(b & 0x07), 4)
        };
        let mut cp = cp;
        for k in 1..len {
            let next = bytes.get(i + k).copied().unwrap_or(0x80);
            cp = cp << 6 | u32::from(next & 0x3F);
        }
        i += len;
        if cp >= 0x10000 {
            let v = cp - 0x10000;
            out.push(0xD800 + (v >> 10) as u16);
            out.push(0xDC00 + (v & 0x3FF) as u16);
        } else {
            out.push(cp as u16);
        }
    }
    out
}

/// An agent and its host: the context of every operation that can run
/// script. It dereferences to the [`Agent`].
pub struct Cx<'a> {
    pub(crate) agent: &'a mut Agent,
    pub host: &'a mut dyn Host,
}

impl Deref for Cx<'_> {
    type Target = Agent;

    #[inline]
    fn deref(&self) -> &Agent {
        self.agent
    }
}

impl DerefMut for Cx<'_> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Agent {
        self.agent
    }
}

/// The error constructors.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ErrorKind {
    Error,
    TypeError,
    RangeError,
    ReferenceError,
    SyntaxError,
    EvalError,
    UriError,
}

impl ErrorKind {
    pub(crate) fn prototype(self) -> Intrinsic {
        match self {
            ErrorKind::Error => Intrinsic::ErrorPrototype,
            ErrorKind::TypeError => Intrinsic::TypeErrorPrototype,
            ErrorKind::RangeError => Intrinsic::RangeErrorPrototype,
            ErrorKind::ReferenceError => Intrinsic::ReferenceErrorPrototype,
            ErrorKind::SyntaxError => Intrinsic::SyntaxErrorPrototype,
            ErrorKind::EvalError => Intrinsic::EvalErrorPrototype,
            ErrorKind::UriError => Intrinsic::UriErrorPrototype,
        }
    }
}

impl Cx<'_> {
    // ----- realms -----

    /// Creates a realm: a global object with the built-ins, which are
    /// themselves made when first used.
    pub fn create_realm(&mut self) -> RealmId {
        let index = self.agent.realms.len() as u32;
        let saved = self.agent.realm;
        let heap = &mut self.agent.heap;
        let null_shape = heap.shapes.root(Value::NULL, 0);
        let object_prototype = heap.alloc_object(Kind::Ordinary, null_shape, 0);
        // [[SetPrototypeOf]] of %Object.prototype% only accepts what it has.
        heap.rec_mut(object_prototype).set_flag(F_K2);
        let object_shape = heap.shapes.root(Value::object(object_prototype), 0);
        // %Function.prototype% is itself a (native) function.
        let (length, name) = (self.agent.names.length, self.agent.names.name);
        let own = heap.shapes.root(Value::object(object_prototype), 2);
        let own = heap.shapes.add(own, length, ATTR_CONFIGURABLE);
        let own = heap.shapes.add(own, name, ATTR_CONFIGURABLE);
        let function_prototype = heap.alloc_object(Kind::Native, own, 4);
        let function_shape2 = heap.shapes.root(Value::object(function_prototype), 2);
        let closure = heap.shapes.root(Value::object(function_prototype), 3);
        let with_length = heap.shapes.add(function_shape2, length, ATTR_CONFIGURABLE);
        let native = heap.shapes.add(with_length, name, ATTR_CONFIGURABLE);
        let global = heap.alloc_object(Kind::Ordinary, object_shape, 0);
        heap.make_dictionary(heap.idx(global));
        let env_shape = heap.shapes.new_dict(Value::NULL, 1);
        let global_env = heap.alloc_object(Kind::Env, env_shape, 1);
        let mut intrinsics = vec![Value::UNDEFINED; Intrinsic::Count as usize];
        intrinsics[Intrinsic::ObjectPrototype as usize] = Value::object(object_prototype);
        intrinsics[Intrinsic::FunctionPrototype as usize] = Value::object(function_prototype);
        self.agent.realms.push(Realm {
            global,
            global_env,
            intrinsics,
            shapes: RealmShapes {
                object: object_shape,
                array: 0,
                closure,
                gen_closure: 0,
                async_closure: 0,
                async_gen_closure: 0,
                native,
            },
            regexp_legacy: Value::UNDEFINED,
        });
        self.agent.realm = index;
        builtins::init_realm(self, function_prototype);
        self.agent.realm = saved;
        RealmId(index)
    }

    /// The current realm.
    #[inline]
    pub(crate) fn realm(&self) -> &Realm {
        &self.agent.realms[self.agent.realm as usize]
    }

    pub fn current_realm(&self) -> RealmId {
        RealmId(self.agent.realm)
    }

    /// The global object of the current realm.
    pub fn global_object(&self) -> ObjRef {
        self.realm().global
    }

    /// An intrinsic object of the current realm, created if need be.
    pub fn intrinsic(&mut self, id: Intrinsic) -> ObjRef {
        let realm = self.agent.realm;
        self.intrinsic_in(realm, id)
    }

    pub(crate) fn intrinsic_in(&mut self, realm: u32, id: Intrinsic) -> ObjRef {
        let Some(r) = self.agent.realms.get(realm as usize) else {
            return ObjRef::new(0, 0);
        };
        if let Some(o) = r.intrinsics[id as usize].as_object() {
            return o;
        }
        let saved = self.agent.realm;
        self.agent.realm = realm;
        builtins::create(self, id);
        self.agent.realm = saved;
        match self.agent.realms[realm as usize].intrinsics[id as usize].as_object() {
            Some(o) => o,
            None => {
                self.agent
                    .heap
                    .set_poison("internal error: intrinsic was not created");
                ObjRef::new(0, 0)
            }
        }
    }

    /// Records an intrinsic of the current realm (for `builtins`).
    pub(crate) fn set_intrinsic(&mut self, id: Intrinsic, object: ObjRef) {
        let realm = self.agent.realm as usize;
        self.agent.realms[realm].intrinsics[id as usize] = Value::object(object);
    }

    /// The intrinsic if it exists already.
    pub(crate) fn intrinsic_if_created(&self, id: Intrinsic) -> Option<ObjRef> {
        self.realm().intrinsics[id as usize].as_object()
    }

    /// The realm a function object belongs to (7.3.24 GetFunctionRealm).
    pub(crate) fn function_realm(&mut self, function: ObjRef) -> JsResult<u32> {
        let mut f = function;
        loop {
            self.tick()?;
            match self.agent.heap.kind(f) {
                Kind::Closure => {
                    if let Some((script, _)) = self.agent.heap.slot(f, 0).as_code()
                        && let Some(Some(linked)) = self.agent.scripts.get(script as usize)
                    {
                        return Ok(linked.realm);
                    }
                    break;
                }
                Kind::Native => {
                    return Ok(self.agent.heap.slot(f, 1).as_raw().unwrap_or(self.agent.realm));
                }
                Kind::Bound => match self.agent.heap.slot(f, 0).as_object() {
                    Some(target) => f = target,
                    None => break,
                },
                Kind::Proxy => {
                    if self.agent.heap.slot(f, 1).is_null() {
                        return Err(
                            self.type_error("Cannot perform 'GetFunctionRealm' on a proxy that has been revoked"),
                        );
                    }
                    match self.agent.heap.slot(f, 0).as_object() {
                        Some(target) => f = target,
                        None => break,
                    }
                }
                _ => break,
            }
        }
        Ok(self.agent.realm)
    }

    // ----- exceptions -----

    /// Throws `value`: `return Err(cx.throw(value))`.
    pub fn throw(&mut self, value: Value) -> Thrown {
        self.agent.pending = value;
        Thrown::Exception
    }

    /// The exception in flight, which is then no longer pending.
    pub fn take_exception(&mut self) -> Value {
        std::mem::replace(&mut self.agent.pending, Value::UNDEFINED)
    }

    /// Creates an error object of the current realm.
    pub fn new_error(&mut self, kind: ErrorKind, message: &str) -> ObjRef {
        let proto = self.intrinsic(kind.prototype());
        let error = self.new_object_of(Kind::Error, Value::object(proto), 0);
        let text = self.string(message);
        let key = PropKey::Key(self.agent.names.message);
        self.define_direct(error, key, text, ATTR_HIDDEN);
        error
    }

    pub fn throw_error(&mut self, kind: ErrorKind, message: &str) -> Thrown {
        let error = self.new_error(kind, message);
        self.throw(Value::object(error))
    }

    pub fn type_error(&mut self, message: &str) -> Thrown {
        self.throw_error(ErrorKind::TypeError, message)
    }

    pub fn range_error(&mut self, message: &str) -> Thrown {
        self.throw_error(ErrorKind::RangeError, message)
    }

    pub fn reference_error(&mut self, message: &str) -> Thrown {
        self.throw_error(ErrorKind::ReferenceError, message)
    }

    pub fn syntax_error(&mut self, message: &str) -> Thrown {
        self.throw_error(ErrorKind::SyntaxError, message)
    }

    pub fn uri_error(&mut self, message: &str) -> Thrown {
        self.throw_error(ErrorKind::UriError, message)
    }

    pub(crate) fn alloc_bigint(&mut self, value: feather_bigint::BigInt) -> Value {
        Value::bigint(self.agent.heap.alloc_bigint(value))
    }

    pub(crate) fn bigint_error(&mut self, err: feather_bigint::BigIntError) -> Thrown {
        match err {
            feather_bigint::BigIntError::InvalidSyntax => self.syntax_error(&err.to_string()),
            _ => self.range_error(&err.to_string()),
        }
    }

    pub(crate) fn load_bigint(&mut self, key: Key) -> JsResult<Value> {
        let text = self.agent.heap.strings.lossy(key.index());
        let bytes = text.as_bytes();
        let bi = if !bytes.is_empty()
            && bytes.len() <= 18
            && bytes.iter().all(u8::is_ascii_digit)
        {
            let mut n = 0u64;
            for &b in bytes {
                n = n * 10 + u64::from(b - b'0');
            }
            feather_bigint::BigInt::from_u64(n)
        } else {
            feather_bigint::BigInt::parse_str(&text).map_err(|e| self.bigint_error(e))?
        };
        Ok(self.alloc_bigint(bi))
    }

    /// Stops the script.
    pub fn terminate(&mut self, why: Termination) -> Thrown {
        if self.agent.termination.is_none() {
            self.agent.termination = Some(why);
        }
        Thrown::Terminate
    }

    /// Stops the script because it used something that is not implemented.
    pub fn unsupported(&mut self, feature: &str) -> Thrown {
        self.terminate(Termination::Unsupported(feature.to_string()))
    }

    // ----- rooting -----

    /// Keeps `value` alive until the running native function returns (or
    /// until `reset_roots`). Needed for a value that native code holds
    /// while it calls into script and that nothing else refers to.
    #[inline]
    pub fn root(&mut self, value: Value) -> Value {
        self.agent.roots.push(value);
        value
    }

    /// The height of the root stack, for `reset_roots`.
    #[inline]
    pub fn roots_mark(&self) -> usize {
        self.agent.roots.len()
    }

    /// Drops the roots made since `mark` (in a loop that roots a value per
    /// iteration).
    #[inline]
    pub fn reset_roots(&mut self, mark: usize) {
        self.agent.roots.truncate(mark);
    }

    // ----- limits -----

    /// Runs `regex.exec_from` while charging matcher steps to the script's
    /// budget, deadline and stop flag.
    pub(crate) fn exec_regexp_with_budget(
        &mut self,
        regex: &feather_regexp::Regex,
        input: &[u16],
        start_index: usize,
    ) -> JsResult<Option<feather_regexp::Captures>> {
        if self.agent.budget <= 0 {
            self.refill_in_native()?;
        }
        let has_budget = self.agent.budget_left.is_some();
        let initial: u64 = if let Some(left) = self.agent.budget_left {
            (self.agent.budget.max(0) as u64).saturating_add(left)
        } else {
            50_000_000
        };
        let mut steps = initial;
        let result = regex.exec_from(input, start_index, &mut steps);
        let used = initial.saturating_sub(steps);
        if has_budget {
            let cur = self.agent.budget.max(0) as u64;
            if used <= cur {
                self.agent.budget -= used as i64;
            } else {
                let over = used - cur;
                self.agent.budget = 0;
                if let Some(left) = self.agent.budget_left.as_mut() {
                    *left = left.saturating_sub(over);
                }
            }
        } else {
            // Charge proportionally so deadline and stop flag are checked promptly.
            let charge = (used / 32).clamp(1, BUDGET_CHUNK) as i64;
            self.agent.budget -= charge;
        }
        match result {
            Ok(caps) => {
                if self.agent.budget <= 0 {
                    self.refill_in_native()?;
                }
                Ok(caps)
            }
            Err(_) => Err(self.terminate(Termination::Budget)),
        }
    }

    /// Counts one unit of work in a native loop, so that the budget also
    /// bounds work done outside bytecode. Never collects.
    #[inline]
    pub fn tick(&mut self) -> JsResult<()> {
        self.agent.budget -= 1;
        if self.agent.budget <= 0 {
            return self.refill_in_native();
        }
        Ok(())
    }

    /// The slow part of `tick`. Native code never collects, so what a long
    /// native loop allocates (the keys of indices past 2^32, strings) only
    /// adds up: the loop is stopped once the heap is past what it may reach
    /// between two collections.
    #[cold]
    fn refill_in_native(&mut self) -> JsResult<()> {
        self.refill()?;
        if self.agent.heap.past_hard_limit() {
            return Err(self.terminate(Termination::OutOfMemory));
        }
        Ok(())
    }

    #[cold]
    fn refill(&mut self) -> JsResult<()> {
        let a = &mut *self.agent;
        if let Some(why) = a.heap.poison() {
            return Err(self.poisoned(why));
        }
        if a.stop.load(Ordering::Relaxed) {
            return Err(self.terminate(Termination::Stopped));
        }
        if let Some(deadline) = a.deadline
            && Instant::now() >= deadline
        {
            return Err(self.terminate(Termination::Budget));
        }
        match a.budget_left {
            Some(0) => Err(self.terminate(Termination::Budget)),
            Some(left) => {
                let chunk = left.min(BUDGET_CHUNK);
                a.budget_left = Some(left - chunk);
                a.budget = chunk as i64;
                Ok(())
            }
            None => {
                a.budget = BUDGET_CHUNK as i64;
                Ok(())
            }
        }
    }

    pub(crate) fn poisoned(&mut self, why: &'static str) -> Thrown {
        if why.starts_with("internal") {
            self.terminate(Termination::Internal(why.to_string()))
        } else {
            self.terminate(Termination::OutOfMemory)
        }
    }

    /// The slow part of a safepoint: budget, stop requests, collection.
    #[cold]
    pub(crate) fn safepoint(&mut self) -> JsResult<()> {
        if self.agent.budget <= 0 {
            self.refill()?;
        }
        if self.agent.heap.gc_pending {
            self.collect();
            if self.agent.heap.bytes() > self.agent.heap.limit {
                return Err(self.terminate(Termination::OutOfMemory));
            }
        }
        if let Some(why) = self.agent.heap.poison() {
            return Err(self.poisoned(why));
        }
        Ok(())
    }

    /// Called when native code is about to run script: bounds the nesting.
    pub(crate) fn enter(&mut self) -> JsResult<()> {
        let here = stack_pointer();
        if self.agent.depth == 0 {
            self.agent.stack_base = here;
        }
        if self.agent.depth >= self.agent.limits.max_native_depth
            || self.agent.stack_base.abs_diff(here) > self.agent.limits.max_stack_bytes
        {
            return Err(self.stack_overflow());
        }
        self.agent.depth += 1;
        Ok(())
    }

    #[inline]
    pub(crate) fn leave(&mut self) {
        self.agent.depth -= 1;
    }

    /// For built-in functions that recurse in Rust over a structure the
    /// script built (nested arrays, chains of bound functions): throws
    /// the RangeError of a stack overflow when the native stack is nearly
    /// used up. Call it once per level.
    pub fn check_stack(&mut self) -> JsResult<()> {
        if self.agent.depth > 0
            && self.agent.stack_base.abs_diff(stack_pointer()) > self.agent.limits.max_stack_bytes
        {
            return Err(self.stack_overflow());
        }
        Ok(())
    }

    #[cold]
    pub(crate) fn stack_overflow(&mut self) -> Thrown {
        self.range_error("Maximum call stack size exceeded")
    }

    // ----- collection -----

    /// Collects garbage now. Everything not reachable from the stack, the
    /// realms, the roots and the host is freed.
    pub fn collect(&mut self) {
        let started = Instant::now();
        let a = &mut *self.agent;
        let bytes_before = a.heap.bytes();
        a.heap.begin_collection();
        let top = a.top.min(a.regs.len());
        for value in &a.regs[..top] {
            a.heap.mark_value(*value);
        }
        for frame in &a.frames {
            a.heap.mark_value(frame.env);
            a.heap.mark_value(frame.callee);
            a.heap.mark_value(frame.new_target);
            a.heap.mark_value(frame.args);
            a.heap.mark_script(frame.script);
        }
        for &generator in &a.active_generators {
            a.heap.mark_object(generator);
        }
        a.heap.mark_value(a.pending);
        for value in a.roots.iter().chain(a.persistent.iter()) {
            a.heap.mark_value(*value);
        }
        for (key, symbol) in &a.symbol_registry {
            a.heap.mark_value(*key);
            a.heap.mark_value(*symbol);
        }
        for job in &a.jobs {
            for value in job.values {
                a.heap.mark_value(value);
            }
        }
        a.heap.mark_value(a.module_record);
        for &(buffer, _, promise) in &a.waiters {
            a.heap.mark_value(buffer);
            a.heap.mark_value(promise);
        }
        for rec in &a.modules {
            for value in rec.values() {
                a.heap.mark_value(value);
            }
            if rec.script != u32::MAX {
                a.heap.mark_script(rec.script);
            }
        }
        for &key in &a.module_names {
            a.heap.mark_key(key);
        }
        for realm in &a.realms {
            a.heap.mark_object(realm.global);
            a.heap.mark_object(realm.global_env);
            a.heap.mark_value(realm.regexp_legacy);
            for value in &realm.intrinsics {
                a.heap.mark_value(*value);
            }
            let s = realm.shapes;
            for shape in [
                s.object,
                s.array,
                s.closure,
                s.gen_closure,
                s.async_closure,
                s.async_gen_closure,
                s.native,
            ] {
                a.heap.mark_shape(shape);
            }
        }
        {
            let heap = &mut a.heap;
            self.host.trace(&mut |value| heap.mark_value(value));
        }
        loop {
            a.heap.trace();
            let mut found = false;
            while let Some(script) = a.heap.take_marked_script() {
                found = true;
                if let Some(Some(linked)) = a.scripts.get(script as usize) {
                    for key in linked.keys.iter() {
                        a.heap.mark_key(*key);
                    }
                    for &template in linked.templates.values() {
                        a.heap.mark_value(template);
                    }
                    for shapes in &linked.env_shapes {
                        for &shape in shapes {
                            a.heap.mark_shape(shape);
                        }
                    }
                }
            }
            if !found && !a.heap.trace_ephemerons() {
                let mut tracer = host::WeakTracer {
                    heap: &mut a.heap,
                    marked_any: false,
                };
                self.host.trace_weak(&mut tracer);
                if !tracer.marked_any {
                    break;
                }
            }
        }
        for index in 0..a.scripts.len() {
            if a.scripts[index].is_some() && !a.heap.script_is_marked(index as u32) {
                a.scripts[index] = None;
                a.script_free.push(index as u32);
            }
        }
        a.last_gc = a.heap.sweep();
        if a.heap.stress {
            a.heap.gc_pending = false;
        }
        self.host.after_collection(&host::Liveness { heap: &a.heap });
        let a = &mut *self.agent;
        let pause = started.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64;
        a.last_gc.bytes_before = bytes_before;
        a.last_gc.bytes_after = a.heap.bytes();
        a.last_gc.pause_ns = pause;
        let t = &mut a.gc_time;
        t.collections += 1;
        t.total_ns = t.total_ns.saturating_add(pause);
        t.max_pause_ns = t.max_pause_ns.max(pause);
        t.peak_bytes = t.peak_bytes.max(bytes_before);
    }

    // ----- running -----

    /// Runs a compiled script in `realm` and returns its completion value
    /// (which is not rooted).
    pub fn run_script(&mut self, script: &Script, realm: RealmId) -> Result<Value, Failure> {
        let result = self.run_script_inner(script, realm.0);
        self.finish(result)
    }

    /// Compiles and runs `source` as a script.
    pub fn eval_script(&mut self, source: &str, realm: RealmId) -> Result<Value, Failure> {
        let result = match crate::compile::compile_script(source) {
            Ok(script) => self.run_script_inner(&script, realm.0),
            Err(error) => {
                let saved = self.agent.realm;
                self.agent.realm = realm.0;
                let thrown = self.compile_error(&error);
                self.agent.realm = saved;
                Err(thrown)
            }
        };
        self.finish(result)
    }

    pub(crate) fn compile_error(&mut self, error: &crate::compile::CompileError) -> Thrown {
        match error {
            crate::compile::CompileError::Syntax(e) => self.syntax_error(&e.message),
            crate::compile::CompileError::Limit(what) => self.range_error(what),
        }
    }

    /// Compiles and runs `source` as a script of `realm` from inside a
    /// native function: errors are thrown like any other.
    pub fn eval_script_nested(&mut self, source: &str, realm: RealmId) -> JsResult<Value> {
        match crate::compile::compile_script(source) {
            Ok(script) => self.run_script_inner(&script, realm.0),
            Err(error) => {
                let saved = self.agent.realm;
                self.agent.realm = realm.0;
                let thrown = self.compile_error(&error);
                self.agent.realm = saved;
                Err(thrown)
            }
        }
    }

    /// Runs `f` with `realm` as the current realm.
    pub fn in_realm<T>(&mut self, realm: RealmId, f: impl FnOnce(&mut Cx<'_>) -> T) -> T {
        let saved = self.agent.realm;
        self.agent.realm = realm.0;
        let result = f(self);
        self.agent.realm = saved;
        result
    }

    /// Turns the result of an outermost call into what the host sees.
    pub fn finish<T>(&mut self, result: JsResult<T>) -> Result<T, Failure> {
        let poison = self.agent.heap.poison();
        if self.agent.depth == 0 {
            self.agent.heap.clear_poison();
        }
        if let Some(why) = poison
            && !matches!(result, Err(Thrown::Terminate))
        {
            // Whatever came out was computed on a heap that had given up.
            self.agent.pending = Value::UNDEFINED;
            self.poisoned(why);
            return Err(Failure::Terminated(self.take_termination()));
        }
        match result {
            Ok(value) => Ok(value),
            Err(Thrown::Exception) => Err(Failure::Thrown(self.take_exception())),
            Err(Thrown::Terminate) => Err(Failure::Terminated(self.take_termination())),
        }
    }

    fn take_termination(&mut self) -> Termination {
        self.agent
            .termination
            .take()
            .unwrap_or_else(|| Termination::Internal("terminated without a reason".to_string()))
    }

    /// Describes an exception value for a report: the name of its
    /// constructor and its message, as far as they can be read safely.
    pub fn describe_exception(&mut self, value: Value) -> (String, String) {
        let mark = self.roots_mark();
        self.root(value);
        let result = self.describe_inner(value);
        self.reset_roots(mark);
        match result {
            Ok(pair) => pair,
            Err(Thrown::Exception) => {
                self.take_exception();
                ("?".to_string(), "(exception while describing)".to_string())
            }
            Err(Thrown::Terminate) => {
                self.agent.termination = None;
                ("?".to_string(), "(stopped while describing)".to_string())
            }
        }
    }

    fn describe_inner(&mut self, value: Value) -> JsResult<(String, String)> {
        let Some(object) = value.as_object() else {
            let text = match value.as_symbol() {
                Some(_) => "Symbol()".to_string(),
                None => {
                    let s = self.to_string(value)?;
                    self.agent.heap.str_lossy(s)
                }
            };
            return Ok((String::new(), text));
        };
        let constructor_key = PropKey::Key(self.agent.names.constructor);
        let name_key = PropKey::Key(self.agent.names.name);
        let message_key = PropKey::Key(self.agent.names.message);
        let constructor = self.get(object, constructor_key, value)?;
        let mut name = String::new();
        if let Some(c) = constructor.as_object() {
            let n = self.get(c, name_key, constructor)?;
            if let Some(s) = n.as_string() {
                name = self.agent.heap.str_lossy(s);
            }
        }
        let message = self.get(object, message_key, value)?;
        let text = if message.is_undefined() {
            String::new()
        } else if let Some(s) = message.as_string() {
            self.agent.heap.str_lossy(s)
        } else if message.is_object() || message.as_symbol().is_some() {
            "(message is not a string)".to_string()
        } else {
            let s = self.to_string(message)?;
            self.agent.heap.str_lossy(s)
        };
        Ok((name, text))
    }

    /// Defines a global of the current realm (writable, configurable, not
    /// enumerable), for hosts.
    pub fn define_global(&mut self, name: &str, value: Value) {
        let global = self.global_object();
        let key = self.key(name);
        self.define_direct(global, key, value, ATTR_WRITABLE | ATTR_CONFIGURABLE);
    }
}
