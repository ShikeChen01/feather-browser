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
pub(crate) mod ic;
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

/// A heap whose collection threshold is at least this is collected
/// incrementally (smaller ones take about a millisecond in one pause).
const INCREMENTAL_HEAP: usize = 4 << 20;
/// Slots a slice of incremental marking traces (about a millisecond).
const SLICE_WORK: usize = 200_000;
/// Slots a slice traces under incremental stress.
const STRESS_SLICE_WORK: usize = 16;
/// Bytes the program may allocate between two slices.
const SLICE_BYTES: usize = 256 << 10;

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

    /// Optional emulated IANA time zone identifier (e.g. `"America/New_York"`),
    /// consulted by `Intl.DateTimeFormat` and `Temporal.Now`.
    fn default_timezone_id(&self) -> Option<&str> {
        None
    }

    /// Optional emulated BCP 47 default locale (e.g. `"de-DE"`), consulted by
    /// `Intl.*` constructors and `String.prototype.toLocale*Case`.
    fn default_locale(&self) -> Option<&str> {
        None
    }

    /// HostEnsureCanCompileStrings (19.2.1.2): asked before `eval` of a
    /// string (`parameters` empty; `direct` for a direct eval) and before
    /// the `Function`, `GeneratorFunction`, `AsyncFunction` and
    /// `AsyncGeneratorFunction` constructors compile what they were given
    /// (`parameters` joined with commas, then `body`), in `realm`. `Err`
    /// refuses: the caller gets an `EvalError` with that message, which
    /// is what a Content Security Policy without 'unsafe-eval' asks for.
    fn ensure_can_compile_strings(
        &mut self,
        _realm: RealmId,
        _parameters: &str,
        _body: &str,
        _direct: bool,
    ) -> Result<(), String> {
        Ok(())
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
    WeakRef,
    WeakRefPrototype,
    FinalizationRegistry,
    FinalizationRegistryPrototype,
    // ECMA-402 (`builtins::intl`), all made together.
    Intl,
    IntlCollator,
    IntlCollatorPrototype,
    IntlNumberFormat,
    IntlNumberFormatPrototype,
    IntlDateTimeFormat,
    IntlDateTimeFormatPrototype,
    IntlPluralRules,
    IntlPluralRulesPrototype,
    IntlRelativeTimeFormat,
    IntlRelativeTimeFormatPrototype,
    IntlListFormat,
    IntlListFormatPrototype,
    IntlDisplayNames,
    IntlDisplayNamesPrototype,
    IntlSegmenter,
    IntlSegmenterPrototype,
    IntlSegmentsPrototype,
    IntlSegmentIteratorPrototype,
    IntlLocale,
    IntlLocalePrototype,
    IntlDurationFormat,
    IntlDurationFormatPrototype,
    // %Intl%.[[FallbackSymbol]]: a symbol, not an object.
    IntlFallbackSymbol,
    // Temporal (`builtins::temporal`), all made together.
    Temporal,
    TemporalNow,
    TemporalDuration,
    TemporalDurationPrototype,
    TemporalInstant,
    TemporalInstantPrototype,
    TemporalPlainDate,
    TemporalPlainDatePrototype,
    TemporalPlainTime,
    TemporalPlainTimePrototype,
    TemporalPlainDateTime,
    TemporalPlainDateTimePrototype,
    TemporalPlainYearMonth,
    TemporalPlainYearMonthPrototype,
    TemporalPlainMonthDay,
    TemporalPlainMonthDayPrototype,
    TemporalZonedDateTime,
    TemporalZonedDateTimePrototype,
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
    /// The host has let go of the realm (`Cx::dispose_realm`): its global
    /// object, environment and intrinsics are no longer roots; they live
    /// while code of the realm (a linked script, a native function) is
    /// reachable, and are dropped at the first collection that finds none.
    pub disposed: bool,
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
    /// (0: not built yet), all functions in one table: function `f`'s
    /// scopes start at `code.scope_base[f]`.
    pub env_shapes: Vec<u32>,
    /// The module record of a module's code; `module::NO_MODULE` for a
    /// script, `module::SKIP_MODULE` for indirect eval code.
    pub module: u32,
    /// The inline caches of the script's property sites (`ic`).
    pub ics: Arc<ic::IcStore>,
}

impl LinkedScript {
    /// The shape made for scope `scope` of function `func`, or 0.
    #[inline]
    pub(crate) fn env_shape(&self, func: u32, scope: usize) -> u32 {
        self.code
            .scope_base
            .get(func as usize)
            .and_then(|&base| self.env_shapes.get(base as usize + scope))
            .copied()
            .unwrap_or(0)
    }

    pub(crate) fn set_env_shape(&mut self, func: u32, scope: usize, shape: u32) {
        if let Some(&base) = self.code.scope_base.get(func as usize)
            && let Some(slot) = self.env_shapes.get_mut(base as usize + scope)
        {
            *slot = shape;
        }
    }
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
    /// Whether a large heap is marked in slices (`Agent::set_incremental_gc`).
    pub(crate) incremental_gc: bool,
    /// Of the collection under way: the heap's bytes when it began, its
    /// threshold, and what the program has allocated since.
    pub(crate) cycle_bytes_before: usize,
    pub(crate) cycle_threshold: usize,
    pub(crate) cycle_allocated: usize,
    /// State of `Math.random`.
    pub(crate) random_state: u64,
    /// The pending jobs (9.5): promise reactions, thenable resolutions,
    /// async continuations and host microtasks, oldest first.
    pub(crate) jobs: std::collections::VecDeque<jobs::Job>,
    /// 9.10.2 [[KeptAlive]]: targets of `WeakRef`s made or dereferenced
    /// since the host's work last ended (`Cx::finish`).
    pub(crate) kept_alive: Vec<Value>,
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
            incremental_gc: true,
            cycle_bytes_before: 0,
            cycle_threshold: 0,
            cycle_allocated: 0,
            random_state: 0,
            jobs: std::collections::VecDeque::new(),
            kept_alive: Vec::new(),
            modules: Vec::new(),
            module_map: HashMap::new(),
            module_names: Vec::new(),
            module_record: Value::UNDEFINED,
            async_order: 0,
            can_block: false,
            waiters: Vec::new(),
        }
    }

    /// Marks what realm `index` keeps: its global object and environment,
    /// its intrinsics and shapes, and its modules.
    fn mark_realm_roots(&mut self, index: u32) {
        let Some(realm) = self.realms.get(index as usize) else {
            return;
        };
        self.heap.mark_object(realm.global);
        self.heap.mark_object(realm.global_env);
        self.heap.mark_value(realm.regexp_legacy);
        for value in &realm.intrinsics {
            self.heap.mark_value(*value);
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
            self.heap.mark_shape(shape);
        }
        for rec in &self.modules {
            if rec.realm != index {
                continue;
            }
            for value in rec.values() {
                self.heap.mark_value(value);
            }
            if rec.script != u32::MAX {
                self.heap.mark_script(rec.script);
            }
        }
    }

    /// After marking: a disposed realm that nothing reached gives up its
    /// references, which this collection frees. Its record stays (a
    /// `RealmId` is never reused), pointing at the heap's dummy object.
    fn release_unmarked_realms(&mut self) {
        for index in 0..self.realms.len() {
            let realm = &mut self.realms[index];
            if !realm.disposed || self.heap.realm_is_marked(index as u32) {
                continue;
            }
            let dummy = ObjRef::new(0, 0);
            realm.global = dummy;
            realm.global_env = dummy;
            realm.regexp_legacy = Value::UNDEFINED;
            realm.intrinsics.fill(Value::UNDEFINED);
            realm.shapes = RealmShapes::default();
            for rec in &mut self.modules {
                if rec.realm == index as u32 {
                    rec.env = Value::UNDEFINED;
                    rec.namespace = Value::UNDEFINED;
                    rec.record = Value::UNDEFINED;
                    rec.meta = Value::UNDEFINED;
                    rec.capability = Value::UNDEFINED;
                    rec.error = None;
                    rec.script = u32::MAX;
                }
            }
        }
    }

    /// Whether collections of a large heap are incremental (the default):
    /// marking then runs in slices of about a millisecond between which
    /// the program goes on, and only the last slice (the roots again, the
    /// weak parts, the sweep) is a longer pause. Off, every collection
    /// is one pause.
    pub fn set_incremental_gc(&mut self, on: bool) {
        self.incremental_gc = on;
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

    /// With [`Agent::set_gc_stress`], each of those collections is a
    /// slice of a few slots of incremental marking instead of a whole
    /// one: for testing the write barrier.
    pub fn set_gc_stress_incremental(&mut self, on: bool) {
        self.heap.stress_incremental = on;
        self.set_gc_stress(on);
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

    /// What the heap's bytes are made of, one `part bytes` line each: for
    /// diagnostics, not for parsing.
    pub fn heap_report(&self) -> String {
        self.heap.report()
    }

    /// Drops what the lazy compilation of every script this agent runs
    /// keeps to compile further functions (the parsed script and its
    /// analysis); a function first called later parses its script again.
    /// For a host that goes idle. Collections drop it too, once it has gone
    /// unused for two of them.
    pub fn release_compile_state(&self) {
        for linked in self.scripts.iter().flatten() {
            linked.code.release_compile_state();
        }
    }

    /// Bytes of the compiled scripts this agent runs (counted once each):
    /// bytecode and tables of the bodies made so far, heads, names, source,
    /// and lazy-compilation state.
    pub fn code_bytes(&self) -> usize {
        let mut seen: Vec<*const crate::bytecode::ScriptCode> = Vec::new();
        let mut total = 0;
        for linked in self.scripts.iter().flatten() {
            let ptr = Arc::as_ptr(&linked.code);
            if !seen.contains(&ptr) {
                seen.push(ptr);
                total += linked.code.heap_bytes() + linked.code.compile_state_bytes();
            }
            total += linked.ics.bytes();
        }
        total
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
        let env_shapes = vec![0u32; code.scope_base.last().copied().unwrap_or(0) as usize];
        let globals = (0..count).map(|_| AtomicU64::new(0)).collect();
        let ics = Arc::new(ic::IcStore::new(code.function_count()));
        let linked = LinkedScript {
            code,
            realm,
            keys: keys.into(),
            globals,
            templates: HashMap::new(),
            regexps: HashMap::new(),
            env_shapes,
            module: module::NO_MODULE,
            ics,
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
            disposed: false,
        });
        self.agent.realm = index;
        builtins::init_realm(self, function_prototype);
        self.agent.realm = saved;
        RealmId(index)
    }

    /// Lets go of a realm (the realm of a frame whose document went away):
    /// its global object, global environment and built-ins stop being
    /// roots. Whatever of it is still reachable (a function of it that
    /// another realm keeps, a job of it in the queue, a running frame)
    /// keeps the whole realm working; when the next collection finds
    /// nothing of it reachable, it is freed. Running code in a realm after
    /// disposing of it is the host's mistake: it then sees an empty
    /// object as its global. Disposing of the current realm, an unknown
    /// realm or a disposed one does nothing.
    pub fn dispose_realm(&mut self, realm: RealmId) {
        if realm.0 == self.agent.realm {
            return;
        }
        if let Some(r) = self.agent.realms.get_mut(realm.0 as usize) {
            r.disposed = true;
        }
    }

    /// Whether `realm` was disposed of ([`Cx::dispose_realm`]).
    pub fn is_realm_disposed(&self, realm: RealmId) -> bool {
        self.agent.realms.get(realm.0 as usize).is_none_or(|r| r.disposed)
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

    /// HostEnsureCanCompileStrings for the current realm
    /// (`Host::ensure_can_compile_strings`): an `EvalError` when the host
    /// refuses.
    pub(crate) fn ensure_can_compile_strings(
        &mut self,
        parameters: &str,
        body: &str,
        direct: bool,
    ) -> JsResult<()> {
        let realm = self.current_realm();
        match self.host.ensure_can_compile_strings(realm, parameters, body, direct) {
            Ok(()) => Ok(()),
            Err(message) => Err(self.throw_error(ErrorKind::EvalError, &message)),
        }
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
            self.collect_now();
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
    ///
    /// Called by the host, it also drops the lazy-compilation state of
    /// every script (`Agent::release_compile_state`): a host collects when
    /// it wants memory back.
    pub fn collect(&mut self) {
        self.agent.heap.give_back = true;
        self.collect_full();
        self.agent.heap.give_back = false;
        self.agent.release_compile_state();
    }

    /// A collection at a safepoint: a whole one for a small heap, else
    /// the next slice of an incremental one (`heap::gc`, "incremental
    /// marking"), which the last slice finishes.
    pub(crate) fn collect_now(&mut self) {
        let heap = &self.agent.heap;
        if heap.stress && heap.stress_incremental {
            if heap.marking {
                self.mark_slice(STRESS_SLICE_WORK);
            } else {
                self.begin_incremental(STRESS_SLICE_WORK);
            }
        } else if heap.marking {
            self.mark_slice(SLICE_WORK);
        } else if !heap.stress
            && self.agent.incremental_gc
            && heap.threshold >= INCREMENTAL_HEAP
            && heap.bytes() < heap.limit / 2
        {
            self.begin_incremental(SLICE_WORK);
        } else {
            self.collect_full();
        }
    }

    /// For the host's event loop, when it is idle: the next slice of the
    /// incremental collection under way, if there is one. Whether one is
    /// still under way after it.
    pub fn collect_slice(&mut self) -> bool {
        if self.agent.heap.marking {
            self.mark_slice(SLICE_WORK);
        }
        self.agent.heap.marking
    }

    /// A whole collection in one pause (one under way is finished).
    pub(crate) fn collect_full(&mut self) {
        let started = Instant::now();
        if self.agent.heap.marking {
            self.finish_collection(started);
            return;
        }
        let a = &mut *self.agent;
        a.cycle_bytes_before = a.heap.bytes();
        a.heap.begin_collection();
        self.mark_roots();
        self.finish_collection(started);
    }

    /// The first slice: the roots, and some of the trace.
    fn begin_incremental(&mut self, work: usize) {
        let started = Instant::now();
        let a = &mut *self.agent;
        a.cycle_bytes_before = a.heap.bytes();
        a.heap.begin_collection();
        a.heap.begin_marking();
        a.cycle_threshold = a.heap.threshold;
        a.cycle_allocated = 0;
        self.mark_roots();
        self.mark_some(work);
        self.end_slice(started);
    }

    /// A later slice: what the barrier recorded, then more of the trace;
    /// the last one also finishes the collection.
    fn mark_slice(&mut self, work: usize) {
        let started = Instant::now();
        let a = &mut *self.agent;
        a.cycle_allocated = a.cycle_allocated.saturating_add(a.heap.since_gc);
        // The program allocating as much as the heap held: finish now
        // rather than let the heap keep growing.
        let behind = a.cycle_allocated > a.cycle_threshold || a.heap.bytes() > a.heap.limit / 2;
        if !behind && self.mark_some(work) {
            self.end_slice(started);
            return;
        }
        self.finish_collection(started);
    }

    /// The bookkeeping after a slice that leaves marking under way.
    fn end_slice(&mut self, started: Instant) {
        let a = &mut *self.agent;
        a.heap.since_gc = 0;
        a.heap.threshold = SLICE_BYTES;
        a.heap.gc_pending = a.heap.stress;
        let pause = started.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64;
        let t = &mut a.gc_time;
        t.slices += 1;
        t.total_ns = t.total_ns.saturating_add(pause);
        t.max_pause_ns = t.max_pause_ns.max(pause);
    }

    /// Traces about `work` slots, with the realms and scripts it reaches;
    /// whether marking has more to do.
    fn mark_some(&mut self, work: usize) -> bool {
        let a = &mut *self.agent;
        a.heap.drain_barrier();
        loop {
            self.take_reached();
            let a = &mut *self.agent;
            let more = a.heap.trace_some(work);
            if more {
                return true;
            }
            if !a.heap.has_marked_realm() && !a.heap.has_marked_script() {
                return false;
            }
        }
    }

    /// Marks what the realms and scripts reached since the last time keep.
    /// Whether there were any.
    fn take_reached(&mut self) -> bool {
        let a = &mut *self.agent;
        let mut found = false;
        while let Some(index) = a.heap.take_marked_realm() {
            found = true;
            a.mark_realm_roots(index);
        }
        while let Some(script) = a.heap.take_marked_script() {
            found = true;
            if let Some(Some(linked)) = a.scripts.get(script as usize) {
                a.heap.mark_realm(linked.realm);
                for key in linked.keys.iter() {
                    a.heap.mark_key(*key);
                }
                for &template in linked.templates.values() {
                    a.heap.mark_value(template);
                }
                for &shape in &linked.env_shapes {
                    if shape != 0 {
                        a.heap.mark_shape(shape);
                    }
                }
            }
        }
        found
    }

    /// Marks the roots: the registers, frames and other values the agent
    /// holds, the realms not disposed of, and what the host holds.
    fn mark_roots(&mut self) {
        let a = &mut *self.agent;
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
        for &value in &a.kept_alive {
            a.heap.mark_value(value);
        }
        a.heap.mark_value(a.module_record);
        for &(buffer, _, promise) in &a.waiters {
            a.heap.mark_value(buffer);
            a.heap.mark_value(promise);
        }
        for &key in &a.module_names {
            a.heap.mark_key(key);
        }
        // A realm the host disposed of is kept only while code of it is
        // reachable (`Realm::disposed`); the others are roots.
        a.heap.track_realms = a.realms.iter().any(|r| r.disposed);
        for (index, realm) in a.realms.iter().enumerate() {
            if !realm.disposed {
                a.heap.mark_realm(index as u32);
            }
        }
        // While marking was under way, realms and scripts already looked
        // at may have made intrinsics, template objects and environment
        // shapes.
        if a.heap.marking {
            for index in 0..a.realms.len() {
                if a.heap.realm_is_marked(index as u32) {
                    a.mark_realm_roots(index as u32);
                }
            }
            for (index, linked) in a.scripts.iter().enumerate() {
                let Some(linked) = linked else {
                    continue;
                };
                if !a.heap.script_is_marked(index as u32) {
                    continue;
                }
                for &template in linked.templates.values() {
                    a.heap.mark_value(template);
                }
                for &shape in &linked.env_shapes {
                    if shape != 0 {
                        a.heap.mark_shape(shape);
                    }
                }
            }
        }
        let heap = &mut a.heap;
        self.host.trace(&mut |value| heap.mark_value(value));
    }

    /// The last pause of a collection: the roots again (if marking was
    /// incremental), the rest of the trace, the weak parts, the sweep.
    fn finish_collection(&mut self, started: Instant) {
        if self.agent.heap.marking {
            self.mark_roots();
        }
        loop {
            self.mark_some(usize::MAX);
            if self.take_reached() {
                continue;
            }
            let a = &mut *self.agent;
            if a.heap.has_mark_work() {
                continue;
            }
            if !a.heap.trace_ephemerons() {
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
        let a = &mut *self.agent;
        if a.heap.marking {
            a.heap.end_marking();
            a.heap.threshold = a.cycle_threshold;
        }
        if a.heap.track_realms {
            a.release_unmarked_realms();
        }
        let cleanup = a.heap.clear_weak();
        for index in 0..a.scripts.len() {
            if a.scripts[index].is_some() && !a.heap.script_is_marked(index as u32) {
                a.scripts[index] = None;
                a.script_free.push(index as u32);
            }
        }
        if !a.heap.stress {
            for linked in a.scripts.iter().flatten() {
                linked.code.age(true);
            }
        }
        let bytes_before = a.cycle_bytes_before;
        a.last_gc = a.heap.sweep();
        // A register file that deep recursion grew is cut back to what the
        // frames now use (with room to spare).
        let keep = (a.top * 2 + 256).max(1024);
        if a.regs.len() > 4 * keep {
            a.regs.truncate(keep);
            a.regs.shrink_to_fit();
        }
        if a.heap.stress {
            a.heap.gc_pending = false;
        }
        self.host.after_collection(&host::Liveness { heap: &a.heap });
        // 9.10.4.1: the cleanup of registries whose targets died runs as a
        // job of the queue.
        for (registry, realm) in cleanup {
            let none = Value::UNDEFINED;
            let job = [Value::object(registry), none, none, none, none];
            if self.enqueue_job(jobs::JobKind::Cleanup, job, realm).is_err() {
                break;
            }
        }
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

    /// Runs a compiled script in `realm` from inside a native function or
    /// a host callback: the completion value, or the error as it is, so an
    /// exception stays pending for the caller to take
    /// ([`Cx::take_exception`]) and report, and a termination goes on
    /// stopping the outer script. Unlike [`Cx::run_script`] it never turns
    /// the outcome into a [`Failure`] and never clears the agent's state
    /// at the end of a run.
    pub fn run_script_nested(&mut self, script: &Script, realm: RealmId) -> JsResult<Value> {
        if self.agent.realms.get(realm.0 as usize).is_none_or(|r| r.disposed) {
            return Err(self.type_error("The realm of the script was disposed of"));
        }
        self.run_script_inner(script, realm.0)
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
            if self.agent.frames.is_empty() {
                // 9.10.3 ClearKeptObjects: the synchronous run is over.
                self.agent.kept_alive.clear();
                // Back with the host: lazy-compilation state that has not
                // been used in this run or the one before is dropped.
                for linked in self.agent.scripts.iter().flatten() {
                    linked.code.age(false);
                }
            }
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
