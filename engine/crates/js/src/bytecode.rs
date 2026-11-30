//! Register bytecode: what the compiler produces and the machine runs.
//!
//! An instruction is a `u32`: the opcode in the low byte, then three 8-bit
//! operands `A`, `B`, `C`, or `A` and a 16-bit `Bx`, or a 24-bit `Ax`.
//! Register operands are relative to the frame's base. Instructions that
//! need more (a name, a jump offset, a wide operand) are followed by one
//! *extension word* that is not an instruction; the table below marks them
//! with `+x`.
//!
//! Compiled code is immutable and refers to names through the script's own
//! name table, so one compiled script can be linked into any number of
//! agents (`vm::Agent::link`).

use std::sync::{Mutex, OnceLock};
use std::sync::Arc;

macro_rules! opcodes {
    ($( $(#[$doc:meta])* $name:ident = $text:literal, )*) => {
        #[allow(dead_code, clippy::enum_variant_names)]
        #[repr(u8)]
        enum OpNumber { $($name,)* Count }

        /// Opcode numbers.
        #[allow(non_upper_case_globals, dead_code)]
        pub(crate) mod op {
            use super::OpNumber;
            $( $(#[$doc])* pub const $name: u8 = OpNumber::$name as u8; )*
            pub const COUNT: u8 = OpNumber::Count as u8;
        }

        /// Opcode names, for the disassembler.
        pub(crate) const OP_NAMES: &[&str] = &[$($text,)*];
    };
}

opcodes! {
    Nop = "nop",
    /// `R[A] = R[B]`
    Move = "move",
    LoadUndef = "load_undef",
    LoadNull = "load_null",
    LoadTrue = "load_true",
    LoadFalse = "load_false",
    /// `R[A] =` the uninitialised-binding marker.
    LoadUninit = "load_uninit",
    /// `R[A] =` the hole marker (an elision in an array literal).
    LoadHole = "load_hole",
    /// `R[A] = sBx`
    LoadInt = "load_int",
    /// `R[A] = numbers[Bx]`
    LoadNum = "load_num",
    /// `R[A] = names[x]` as a string. `+x`
    LoadStr = "load_str",
    /// `R[A] =` BigInt parsed from `names[x]`. `+x`
    LoadBigInt = "load_bigint",
    LoadThis = "load_this",
    /// `R[A] =` the global object of the function's realm.
    LoadGlobalThis = "load_global_this",
    /// `R[A] =` the running function.
    LoadCallee = "load_callee",
    LoadNewTarget = "load_new_target",
    /// ReferenceError if `R[A]` is uninitialised; `x` names the binding. `+x`
    CheckTdz = "check_tdz",
    /// TypeError: assignment to the constant named `x`. `+x`
    ThrowConst = "throw_const",
    /// ReferenceError: invalid assignment target.
    ThrowRef = "throw_ref",
    /// `R[A] = env(B hops up).slot[C]`
    GetEnv = "get_env",
    /// `env(B hops up).slot[C] = R[A]`
    SetEnv = "set_env",
    /// As `GetEnv` with `x = hops << 20 | slot`. `+x`
    GetEnvX = "get_env_x",
    SetEnvX = "set_env_x",
    /// New environment of scope `Bx`, child of the current one.
    PushEnv = "push_env",
    PopEnv = "pop_env",
    /// Replaces the current environment by a copy (a fresh binding per
    /// loop iteration).
    CloneEnv = "clone_env",
    /// `R[A] =` the current environment.
    SaveEnv = "save_env",
    /// The current environment `= R[A]`.
    RestoreEnv = "restore_env",
    /// New object environment for `with (R[A])`.
    PushWith = "push_with",
    /// `R[A] =` the global binding `x`; ReferenceError if there is none. `+x`
    GetGlobal = "get_global",
    /// As `GetGlobal`, but undefined if there is none (`typeof x`). `+x`
    GetGlobalT = "get_global_t",
    /// Assigns `R[A]` to the global binding `x`. `+x`
    SetGlobal = "set_global",
    /// Initialises the global lexical binding `x` with `R[A]`. `+x`
    InitGlobal = "init_global",
    /// `R[A] =` the binding `x` found through the environment chain. `+x`
    GetName = "get_name",
    GetNameT = "get_name_t",
    /// Assigns `R[A]` to the binding `x` found through the chain. `+x`
    SetName = "set_name",
    /// `R[A] =` the environment that has the binding `x` now (a reference's
    /// base), for an assignment whose right side runs first. `+x`
    ResolveName = "resolve_name",
    /// PutValue: assigns `R[A]` to `x` in the base `R[B]`. `+x`
    PutName = "put_name",
    /// `R[A] =` the binding `x`, `R[A + 1] =` the `this` a call of it gets
    /// (the object of a `with`, or undefined). `+x`
    GetNameCall = "get_name_call",
    /// `R[A] = delete x` (sloppy code). `+x`
    DeleteName = "delete_name",
    /// GetValue: `R[A] =` the binding `x` of the base `R[B]`. `+x`
    GetNameFrom = "get_name_from",
    /// Declares `x` in the variable environment. B: 0 a `var`, 1 a function
    /// with the value `R[A]`, 2 an Annex B function name, 3 the Annex B
    /// assignment of `R[A]`. `+x`
    DeclareVar = "declare_var",
    /// TypeError if `R[A]` is undefined or null.
    RequireCoercible = "require_coercible",
    /// `R[A] = R[B].x` `+x` (a property site)
    GetField = "get_field",
    /// `R[A].x = R[B]` `+x`
    SetField = "set_field",
    /// `R[A] = R[B][R[C]]`
    GetIndex = "get_index",
    /// `R[A][R[B]] = R[C]`
    SetIndex = "set_index",
    /// `R[A] = delete R[B].x` `+x`
    DeleteField = "delete_field",
    /// `R[A] = delete R[B][R[C]]`
    DeleteIndex = "delete_index",
    /// Defines the own data property `x` of `R[A]` as `R[B]`. `+x`
    DefineField = "define_field",
    /// Defines the own data property `R[B]` of `R[A]` as `R[C]`.
    DefineIndex = "define_index",
    /// Defines a getter / setter `R[C]` under the key `R[B]` of `R[A]`.
    DefineGetter = "define_getter",
    DefineSetter = "define_setter",
    /// Names the function `R[A]` after the key `R[B]`; C: 0 plain, 1 `get`,
    /// 2 `set`.
    SetFunctionName = "set_function_name",
    /// `__proto__: R[B]` in the object literal `R[A]`.
    SetProto = "set_proto",
    /// Copies the own enumerable properties of `R[B]` into `R[A]`.
    CopyDataProps = "copy_data_props",
    /// `R[A] = ToPropertyKey(R[B])`
    ToPropertyKey = "to_property_key",
    /// `R[A] = ToNumeric(R[B])`
    ToNumeric = "to_numeric",
    /// `R[A] = ToString(R[B])`
    ToString = "to_string",
    NewObject = "new_object",
    /// `R[A] =` a new array with room for `Bx` elements.
    NewArray = "new_array",
    /// Appends `R[B]` (possibly the hole) to the array `R[A]`.
    ArrayPush = "array_push",
    /// Appends everything `R[B]` iterates to the array `R[A]`.
    ArraySpread = "array_spread",
    /// `R[A] =` a closure of function `Bx` of the script.
    NewClosure = "new_closure",
    /// As `NewClosure` with the function in `x`. `+x`
    NewClosureX = "new_closure_x",
    /// `R[A] =` the template object of the tagged template `Bx` of the
    /// function (13.2.8.4 GetTemplateObject).
    GetTemplate = "get_template",
    /// `R[A] =` a new `RegExp` object for literal `Bx` of the function.
    NewRegExp = "new_regexp",
    /// As `NewRegExp` with the literal index in `x`. `+x`
    NewRegExpX = "new_regexp_x",

    // `R[A] = R[B] op R[C]`
    Add = "add",
    Sub = "sub",
    Mul = "mul",
    Div = "div",
    Mod = "mod",
    Exp = "exp",
    BitAnd = "bit_and",
    BitOr = "bit_or",
    BitXor = "bit_xor",
    Shl = "shl",
    Shr = "shr",
    UShr = "ushr",
    Eq = "eq",
    Ne = "ne",
    StrictEq = "strict_eq",
    StrictNe = "strict_ne",
    Lt = "lt",
    Le = "le",
    Gt = "gt",
    Ge = "ge",
    In = "in",
    InstanceOf = "instance_of",
    /// `R[A] = R[B] + sC` and friends: the right operand is a small integer.
    AddI = "add_i",
    SubI = "sub_i",
    // `R[A] = op R[B]`
    Neg = "neg",
    /// Unary plus: ToNumber.
    Plus = "plus",
    Not = "not",
    BitNot = "bit_not",
    Typeof = "typeof",
    /// `R[A] = R[B] + 1` where `R[B]` is already numeric.
    Inc = "inc",
    Dec = "dec",

    /// `pc += sAx`
    Jump = "jump",
    /// A backward jump: also the place where the budget is checked.
    Loop = "loop",
    /// Jump by `x` if `R[A]` is truthy. `+x`
    JumpIfTrue = "jump_if_true",
    JumpIfFalse = "jump_if_false",
    JumpIfNullish = "jump_if_nullish",
    JumpIfNotNullish = "jump_if_not_nullish",
    JumpIfUndef = "jump_if_undef",
    JumpIfNotUndef = "jump_if_not_undef",
    /// Jump by `x` if `R[A]` is the integer `B`. `+x`
    JumpIfInt = "jump_if_int",
    /// Jump by `x` unless `R[B] < R[C]` (A unused); the fused loop test. `+x`
    JumpIfNotLt = "jump_if_not_lt",
    JumpIfNotLe = "jump_if_not_le",
    JumpIfNotGt = "jump_if_not_gt",
    JumpIfNotGe = "jump_if_not_ge",

    /// Calls `R[A]` with this `R[A + 1]` and `B` arguments from `R[A + 2]`;
    /// the result goes to `R[A]`.
    Call = "call",
    /// As `Call`, the arguments being the elements of the array `R[A + 2]`.
    CallSpread = "call_spread",
    /// `new R[A]` with `B` arguments from `R[A + 2]`; result in `R[A]`.
    New = "new",
    NewSpread = "new_spread",
    /// As `Call`; if the callee is the realm's `eval` this is a direct
    /// eval, whose code sees `this` in `R[C]` and `new.target` in `R[C + 1]`.
    CallEval = "call_eval",
    Return = "return",
    ReturnUndef = "return_undef",
    Throw = "throw",

    /// `R[A] =` a key enumerator for `for (.. in R[B])`.
    ForInPrep = "for_in_prep",
    /// `R[A] =` the next key of the enumerator `R[B]`; jump by `x` when
    /// there is none. `+x`
    ForInNext = "for_in_next",
    /// `R[A] =` an iterator record for the iterable `R[B]` (C = 1: an
    /// async iterator record, 7.4.3 GetIterator with kind async).
    GetIterator = "get_iterator",
    /// `R[A] =` the next value of the iterator record `R[B]`; jump by `x`
    /// when it is done. `+x`
    IterNext = "iter_next",
    /// Closes the iterator record `R[A]` (calls `return`). B = 1: an
    /// exception is on its way, errors of `return` are ignored.
    IterClose = "iter_close",

    /// `R[A] =` the arguments object.
    CreateArguments = "create_arguments",
    /// `R[A] =` an array of the arguments from index `B` on.
    CreateRest = "create_rest",

    // ----- classes, super and private elements -----
    /// `R[A] = GetSuperBase(R[B])` (with RequireObjectCoercible).
    LoadSuperBase = "load_super_base",
    /// `R[A] = R[B].[[Get]](site, R[B + 1])`. `+x`
    GetSuperField = "get_super_field",
    /// `R[A].[[Set]](site, R[B], R[A + 1])`. `+x`
    SetSuperField = "set_super_field",
    /// `R[A] = R[B].[[Get]](ToPropertyKey(R[C]), R[B + 1])`.
    GetSuperIndex = "get_super_index",
    /// `R[A].[[Set]](ToPropertyKey(R[B]), R[C], R[A + 1])`.
    SetSuperIndex = "set_super_index",
    /// Sets `R[A].[[HomeObject]] = R[B]`.
    SetHomeObject = "set_home_object",
    /// Throws ReferenceError if `R[A]` is uninitialized (`this` in derived constructor).
    CheckThisInit = "check_this_init",
    /// Stores the current function `env` in `regs[base - 1]`, sets `FRAME_THIS_IN_ENV`,
    /// and initializes `env` slot 1 (`this`) to `Value::UNINIT`.
    BindDerivedThisEnv = "bind_derived_this_env",
    /// `R[A] = heap.slot(R[B], 1)` (reads derived `this` from its env record).
    LoadThisFromEnv = "load_this_from_env",
    /// `R[A] =` environment record `Bx` hops up from `env`.
    GetEnvObj = "get_env_obj",
    /// `R[A] = GetPrototypeOf(R[B])` (used for `GetSuperConstructor`).
    GetProtoOf = "get_proto_of",
    /// `super(...args)`: `R[A]` = super_ctor (and result), `R[A+1]` = new_target,
    /// `R[A+2]` = callee, `R[A+3]` = this_env (or undefined), `B` args from `R[A+4]`.
    SuperCall = "super_call",
    /// As `SuperCall`, with spread argument array in `R[A + 4]`.
    SuperCallSpread = "super_call_spread",
    /// Default derived constructor body: `super(...raw_args)` without Array iterator.
    DefaultSuperCall = "default_super_call",
    /// `InitializeInstanceElements(this, callee)` for base class constructors.
    InitInstanceElements = "init_instance_elements",
    /// Creates class constructor in `R[A]` and prototype in `R[A + 1]`.
    /// `B` = superclass register (if `C & 1 != 0`); `x` = constructor function unit. `+x`
    CreateClass = "create_class",
    /// Defines non-enumerable class method `R[C]` under key `R[B]` of `R[A]`.
    DefineClassMethod = "define_class_method",
    /// Defines non-enumerable class getter / setter `R[C]` under key `R[B]` of `R[A]`.
    DefineClassGetter = "define_class_getter",
    DefineClassSetter = "define_class_setter",
    /// Sets class `R[A]`'s `name` from key `R[B]`, then defines `R[A].prototype = R[C]`
    /// and `R[C].constructor = R[A]`.
    SetClassName = "set_class_name",
    /// `R[A] =` an empty internal `Kind::List`.
    NewList = "new_list",
    /// Appends `R[B]` to internal `Kind::List` `R[A]`.
    ListPush = "list_push",
    /// Attaches instance fields list `R[B]` and instance private methods list `R[C]` to class `R[A]`.
    SetClassElements = "set_class_elements",
    /// Runs static fields & static blocks in list `R[B]` with receiver `R[A]`.
    RunStaticElements = "run_static_elements",
    /// Pushes a fresh `Kind::PrivateEnv` for scope `Bx` with fresh `Kind::PrivateName`s.
    PushPrivateEnv = "push_private_env",
    /// Stores closure `R[B]` onto `Kind::PrivateName` `R[A]` (C: 0 method, 1 getter, 2 setter).
    InitPrivateMethod = "init_private_method",
    /// Looks up `PrivateName` `x` in enclosing `Kind::PrivateEnv` chain (direct eval). `+x`
    GetPrivateNameDynamic = "get_private_name_dynamic",
    /// `R[A] = PrivateGet(R[B], R[C])`.
    GetPrivate = "get_private",
    /// `PrivateSet(R[A], R[B], R[C])`.
    SetPrivate = "set_private",
    /// `R[A] = PrivateIn(R[B], R[C])` (`#x in obj`: `R[B]` = PrivateName, `R[C]` = obj).
    HasPrivate = "has_private",
    /// `PrivateMethodOrAccessorAdd(R[A], R[B])`.
    AddPrivateBrand = "add_private_brand",
    /// `DefineField`: adds private field or creates public data property `R[B]` = `R[C]` on `R[A]`.
    DefineClassField = "define_class_field",

    // ----- generators -----
    /// Suspends the generator at `SuspendedStart` after parameter instantiation
    /// and returns the fresh generator object to the caller.
    GeneratorStart = "generator_start",
    /// Suspends the generator yielding `{ value: R[B], done: false }`.
    /// On `.next(v)`: `R[A] = v`. On `.return(v)`: `R[A] = v` and jump by `x`. `+x`
    Yield = "yield",
    /// Suspends the generator yielding `R[C]` directly (for `yield*`).
    /// On resume: `R[A] = received`, `R[B] = 0 (next) | 1 (throw) | 2 (return)`.
    YieldRaw = "yield_raw",
    /// One step of `yield*`: input `R[A]` (received value), `R[B]` (iterator record),
    /// `R[C]` (0=next, 1=throw, 2=return). Output: `R[A]` (result/value),
    /// `R[C]` (0=yield raw `R[A]`, 1=done normal, 2=done return).
    YieldStarStep = "yield_star_step",

    // ----- async functions -----
    /// The first instruction of an async function: `R[A] =` the record of
    /// its suspendable frame (a `Kind::Generator`), which holds the
    /// function's promise in slot 1.
    AsyncStart = "async_start",
    /// `R[A] = await R[B]` in the async function whose frame record is
    /// `R[C]`: suspends the frame and gives its promise to the caller; the
    /// job that resumes it stores the fulfilled value, or throws the
    /// rejection here.
    Await = "await",
    /// Resolves (C = 0) or rejects (C = 1) the promise of frame record
    /// `R[B]` with `R[A]`, and returns that promise.
    AsyncReturn = "async_return",

    // ----- async generators and async iteration -----
    /// `yield R[B]` in the async generator `R[C]` (27.6.3.8
    /// AsyncGeneratorYield; the value was awaited before): settles the
    /// oldest request and suspends unless another one waits. On `next(v)`:
    /// `R[A] = v`; on `return(v)`: `R[A] =` the awaited `v` and jump by `x`. `+x`
    AsyncGenYield = "async_gen_yield",
    /// The yield of `yield*` in the async generator `R[C]`: yields `R[A]`
    /// as it is; on resume `R[A] =` the value, `R[B] =` 0 (next), 1
    /// (throw) or 2 (return, the value awaited).
    AsyncGenYieldRaw = "async_gen_yield_raw",
    /// The end of the body of the async generator `R[B]`: completes it
    /// with `R[A]`, normally (C = 0) or by throwing (C = 1), and settles
    /// the requests that wait.
    AsyncGenReturn = "async_gen_return",
    /// A step of `yield*` in an async generator (15.5.5): `R[A]` the
    /// value, `R[B]` the iterator record, `R[C]` the state. 0/1/2 (next,
    /// throw, return received): calls the iterator and sets 10 to 13 (what
    /// to do with the result, which the next instruction awaits); 10 to
    /// 13 (awaited): sets 0 (yield `R[A]`), 1 (done, value) or 2 (return
    /// `R[A]`), or throws.
    AsyncYieldStar = "async_yield_star",
    /// `R[A] =` the result of calling the `next` method of the iterator
    /// record `R[B]` (`for await`, before the await).
    AsyncIterCall = "async_iter_call",
    /// `R[A]` is an awaited iterator result of record `R[B]`: TypeError if
    /// not an object; jump by `x` if it is done; else `R[A] =` its value. `+x`
    IterResult = "iter_result",
    /// AsyncIteratorClose of the record `R[B]`, before the await: jump by
    /// `x` when nothing is to be awaited, else `R[A] =` the result of
    /// `return()`. C = 1: an exception is on its way, errors are ignored. `+x`
    AsyncIterClose = "async_iter_close",
    /// TypeError if `R[A]` (the awaited result of `return()`) is not an
    /// object.
    RequireObject = "require_object",

    // ----- explicit resource management -----
    /// `R[A] =` a new dispose capability (an internal list).
    NewDisposeStack = "new_dispose_stack",
    /// AddDisposableResource of `R[B]` to the capability `R[A]`; C = 1:
    /// `await using`.
    AddDisposable = "add_disposable",
    /// DisposeResources of the capability `R[A]` without awaits; the
    /// completion is `R[B]` (the kind of a `finally` block) and `R[B + 1]`.
    DisposeSync = "dispose_sync",
    /// A step of DisposeResources of the capability `R[B]` with the
    /// completion `R[C]`, `R[C + 1]`: `R[A + 1] =` 0 when done, else 1 and
    /// `R[A] =` the value to await.
    DisposeStep = "dispose_step",
    /// The exception `R[A]` (a rejected await of a disposal) becomes the
    /// completion `R[B]`, `R[B + 1]`, suppressing an earlier one.
    DisposeMerge = "dispose_merge",

    // ----- modules -----
    /// The end of a module's instantiation (InitializeEnvironment): its
    /// functions exist; the frame (record `R[A]`) is saved until the
    /// module is evaluated.
    ModuleInit = "module_init",
    /// `R[A]` read from an import binding: the binding of the exporting
    /// module it stands for (an internal list `[env, slot]`) is read;
    /// uninitialised, a ReferenceError naming `x`. `+x`
    ImportDeref = "import_deref",
    /// `R[A] = import.meta`.
    ImportMeta = "import_meta",
    /// `R[A] = import(R[B], R[C])`.
    ImportCall = "import_call",

    Debugger = "debugger",
    /// Stops the script: the feature named `x` is not implemented yet. `+x`
    Unsupported = "unsupported",
}

/// Does the opcode take an extension word?
pub(crate) fn has_ext(opcode: u8) -> bool {
    matches!(
        opcode,
        op::LoadStr
            | op::LoadBigInt
            | op::CheckTdz
            | op::ThrowConst
            | op::GetEnvX
            | op::SetEnvX
            | op::GetGlobal
            | op::GetGlobalT
            | op::SetGlobal
            | op::InitGlobal
            | op::GetName
            | op::GetNameT
            | op::SetName
            | op::ResolveName
            | op::PutName
            | op::GetNameCall
            | op::DeleteName
            | op::GetField
            | op::SetField
            | op::DeleteField
            | op::DefineField
            | op::NewClosureX
            | op::NewRegExpX
            | op::JumpIfTrue
            | op::JumpIfFalse
            | op::JumpIfNullish
            | op::JumpIfNotNullish
            | op::JumpIfUndef
            | op::JumpIfNotUndef
            | op::JumpIfInt
            | op::JumpIfNotLt
            | op::JumpIfNotLe
            | op::JumpIfNotGt
            | op::JumpIfNotGe
            | op::GetNameFrom
            | op::DeclareVar
            | op::ForInNext
            | op::IterNext
            | op::GetSuperField
            | op::SetSuperField
            | op::CreateClass
            | op::GetPrivateNameDynamic
            | op::Yield
            | op::AsyncGenYield
            | op::IterResult
            | op::AsyncIterClose
            | op::ImportDeref
            | op::Unsupported
    )
}

#[inline]
pub(crate) const fn abc(opcode: u8, a: u8, b: u8, c: u8) -> u32 {
    opcode as u32 | (a as u32) << 8 | (b as u32) << 16 | (c as u32) << 24
}

#[inline]
pub(crate) const fn abx(opcode: u8, a: u8, bx: u16) -> u32 {
    opcode as u32 | (a as u32) << 8 | (bx as u32) << 16
}

#[inline]
pub(crate) const fn asbx(opcode: u8, a: u8, sbx: i16) -> u32 {
    abx(opcode, a, sbx as u16)
}

/// An instruction with a signed 24-bit operand.
#[inline]
pub(crate) const fn sax(opcode: u8, offset: i32) -> u32 {
    opcode as u32 | ((offset as u32) << 8)
}

pub(crate) const SAX_MAX: i32 = (1 << 23) - 1;
pub(crate) const SAX_MIN: i32 = -(1 << 23);

#[inline(always)]
pub(crate) const fn ins_op(ins: u32) -> u8 {
    ins as u8
}

#[inline(always)]
pub(crate) const fn ins_a(ins: u32) -> usize {
    ((ins >> 8) & 0xFF) as usize
}

#[inline(always)]
pub(crate) const fn ins_b(ins: u32) -> usize {
    ((ins >> 16) & 0xFF) as usize
}

#[inline(always)]
pub(crate) const fn ins_c(ins: u32) -> usize {
    (ins >> 24) as usize
}

#[inline(always)]
pub(crate) const fn ins_bx(ins: u32) -> usize {
    (ins >> 16) as usize
}

#[inline(always)]
pub(crate) const fn ins_sbx(ins: u32) -> i32 {
    (ins >> 16) as u16 as i16 as i32
}

#[inline(always)]
pub(crate) const fn ins_sax(ins: u32) -> i32 {
    (ins as i32) >> 8
}

/// Flags of a compiled function.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(crate) struct CodeFlags(pub u32);

impl CodeFlags {
    pub const STRICT: u32 = 1;
    pub const ARROW: u32 = 1 << 1;
    /// May be called with `new`: an ordinary function, not an arrow,
    /// method, accessor, generator or async function.
    pub const CONSTRUCTOR: u32 = 1 << 2;
    /// The actual arguments are kept as a list for `arguments` or a rest
    /// parameter.
    pub const KEEP_ARGUMENTS: u32 = 1 << 3;
    /// The `arguments` object is mapped (sloppy, simple parameters).
    pub const MAPPED_ARGUMENTS: u32 = 1 << 4;
    /// Top-level code of a script.
    pub const SCRIPT: u32 = 1 << 5;
    /// Top-level code of an eval.
    pub const EVAL: u32 = 1 << 6;
    pub const METHOD: u32 = 1 << 7;
    pub const GENERATOR: u32 = 1 << 8;
    pub const ASYNC: u32 = 1 << 9;
    /// Getter or setter (no `prototype`, like a method).
    pub const ACCESSOR: u32 = 1 << 10;
    /// Code in which `new.target` is meaningful (a function, or eval code
    /// inside one).
    pub const IN_FUNCTION: u32 = 1 << 11;
    /// A function expression that has a binding for its own name.
    pub const NAMED_EXPRESSION: u32 = 1 << 12;
    /// A class constructor (`[[IsClassConstructor]]`, throws without `new`).
    pub const CLASS_CONSTRUCTOR: u32 = 1 << 13;
    /// A derived class constructor (`[[ConstructorKind]] = derived`).
    pub const DERIVED_CONSTRUCTOR: u32 = 1 << 14;
    /// A class field initializer or static block (forbids `arguments` in direct eval).
    pub const FIELD_INIT: u32 = 1 << 15;
    /// Has a `[[HomeObject]]` (or direct eval / arrow inside one): `super.x` allowed.
    pub const HAS_HOME_OBJECT: u32 = 1 << 16;
    /// Has inline strict-mode PC ranges (class definition inside sloppy code).
    pub const HAS_STRICT_RANGES: u32 = 1 << 17;
    /// Top-level code of a module.
    pub const MODULE: u32 = 1 << 18;

    #[inline]
    pub fn has(self, flag: u32) -> bool {
        self.0 & flag != 0
    }
}

/// A `try` range: an exception thrown at a `pc` in `start..end` continues
/// at `target` with the value in register `reg`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Handler {
    pub start: u32,
    pub end: u32,
    pub target: u32,
    pub reg: u8,
}

/// Attribute bits of a binding in a scope description.
pub(crate) const BIND_MUTABLE: u8 = 1;
/// `var`-like: a `var` of the same name in eval code is no clash.
pub(crate) const BIND_VAR: u8 = 2;
/// Starts uninitialised (`let`, `const`).
pub(crate) const BIND_LEXICAL: u8 = 4;
/// Assignment throws even in sloppy code (`const`).
pub(crate) const BIND_STRICT: u8 = 8;

/// The layout of one environment record: its bindings in slot order.
#[derive(Clone, Debug, Default)]
pub(crate) struct ScopeDesc {
    /// Name (index into the script's names) and `BIND_*` bits per slot.
    pub bindings: Vec<(u32, u8)>,
    /// A variable environment: `var`s of sloppy eval code land here.
    pub is_var_scope: bool,
    /// The parameter scope of a function whose body has a scope of its
    /// own. For eval code in a parameter initialiser it stands in for the
    /// separate variable environment of 10.2.11 step 20: its `var`s land
    /// here, but must not have the name of a parameter.
    pub is_param_scope: bool,
    /// A class private environment (`Kind::PrivateEnv`): `bindings` holds
    /// `(name_idx, priv_kind_bits)` for each private element declared in the class.
    pub is_private_scope: bool,
}

/// Declarations instantiated by name before a script or eval code runs.
#[derive(Clone, Debug, Default)]
pub(crate) struct TopDeclarations {
    /// Names (indices into the script's names).
    pub vars: Vec<u32>,
    /// Name and function index, in source order, one entry per name (the
    /// last declaration).
    pub functions: Vec<(u32, u32)>,
    /// Name and constness.
    pub lexical: Vec<(u32, bool)>,
    /// Annex B.3.3 function names.
    pub annex_functions: Vec<u32>,
}

/// The strings of one tagged template: name indices, `u32::MAX` for a
/// cooked string that does not exist (an invalid escape).
#[derive(Debug, Default)]
pub(crate) struct TemplateSite {
    pub cooked: Vec<u32>,
    pub raw: Vec<u32>,
}

/// One compiled function (or the top-level code of a script or eval).
#[derive(Debug, Default)]
pub(crate) struct FunctionCode {
    /// The tagged templates in the function.
    pub templates: Vec<TemplateSite>,
    /// Regular expression literals `(pattern_name, flags_name)`.
    pub regexps: Vec<(u32, u32)>,
    pub code: Vec<u32>,
    pub numbers: Vec<f64>,
    pub handlers: Vec<Handler>,
    pub scopes: Vec<ScopeDesc>,
    /// Property sites: the name each `GetField`-like instruction uses.
    /// Indexed by the instruction's extension word, so that a cache can sit
    /// beside the code, per agent.
    pub sites: Vec<u32>,
    /// Registers the frame needs.
    pub nregs: u32,
    /// Formal parameters (they arrive in the first registers).
    pub nparams: u32,
    /// The `length` property: parameters before the first default or rest.
    pub length: u32,
    /// Index into the script's names, or `u32::MAX`.
    pub name: u32,
    pub flags: CodeFlags,
    /// Source range, for `Function.prototype.toString`.
    pub span: (u32, u32),
    /// Parameter index -> environment slot, for a mapped arguments object
    /// (`u32::MAX`: not mapped).
    pub mapped: Vec<u32>,
    /// `(pc, source offset)` pairs in increasing pc order, packed
    /// (`encode_positions`): each pair is the pc step and the zigzag offset
    /// step as LEB128 varints, two or three bytes a pair for most code.
    pub positions: Vec<u8>,
    /// Bytecode PC ranges `[start, end)` that execute in strict mode inside an
    /// otherwise sloppy function (e.g. class heritage & computed keys).
    pub strict_ranges: Vec<(u32, u32)>,
    pub decls: Option<Box<TopDeclarations>>,
}

/// Packs `(pc, source offset)` pairs (pc increasing) for
/// `FunctionCode::positions`.
pub(crate) fn encode_positions(pairs: &[(u32, u32)]) -> Vec<u8> {
    fn varint(out: &mut Vec<u8>, mut value: u32) {
        while value >= 0x80 {
            out.push((value as u8 & 0x7f) | 0x80);
            value >>= 7;
        }
        out.push(value as u8);
    }
    let mut out = Vec::with_capacity(pairs.len() * 3);
    let (mut pc, mut offset) = (0u32, 0u32);
    for &(at, source) in pairs {
        varint(&mut out, at.wrapping_sub(pc));
        let step = source.wrapping_sub(offset) as i32;
        varint(&mut out, ((step << 1) ^ (step >> 31)) as u32);
        pc = at;
        offset = source;
    }
    out
}

fn read_varint(bytes: &[u8], at: &mut usize) -> Option<u32> {
    let mut value = 0u32;
    let mut shift = 0;
    loop {
        let byte = *bytes.get(*at)?;
        *at += 1;
        value |= u32::from(byte & 0x7f).checked_shl(shift)?;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
        if shift > 28 {
            return None;
        }
    }
}

impl FunctionCode {
    /// The source offset of the instruction at `pc`: that of the last
    /// position recorded at or before it.
    pub(crate) fn source_offset(&self, pc: u32) -> Option<u32> {
        let (mut at, mut cur_pc, mut offset) = (0usize, 0u32, 0u32);
        let mut found = None;
        while at < self.positions.len() {
            let step = read_varint(&self.positions, &mut at)?;
            let zig = read_varint(&self.positions, &mut at)?;
            cur_pc = cur_pc.wrapping_add(step);
            offset = offset.wrapping_add(((zig >> 1) as i32 ^ -((zig & 1) as i32)) as u32);
            if cur_pc > pc {
                break;
            }
            found = Some(offset);
        }
        found
    }

    /// Gives back the spare capacity of the tables.
    pub(crate) fn shrink(&mut self) {
        self.templates.shrink_to_fit();
        self.regexps.shrink_to_fit();
        self.code.shrink_to_fit();
        self.numbers.shrink_to_fit();
        self.handlers.shrink_to_fit();
        for scope in &mut self.scopes {
            scope.bindings.shrink_to_fit();
        }
        self.scopes.shrink_to_fit();
        self.sites.shrink_to_fit();
        self.mapped.shrink_to_fit();
        self.positions.shrink_to_fit();
        self.strict_ranges.shrink_to_fit();
    }

    /// Whether the instruction whose `pc` was just incremented to `pc_after`
    /// lies inside an inline strict-mode range (class definition in sloppy code).
    #[cold]
    #[inline(never)]
    pub(crate) fn is_strict_pc(&self, pc_after: u32) -> bool {
        let at = pc_after.saturating_sub(1);
        self.strict_ranges
            .iter()
            .any(|&(start, end)| start <= at && at < end)
    }
}

/// What is known of a function without its body: enough to make a
/// closure of it and to answer `length`, `name` and `toString`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct FunctionHead {
    pub flags: CodeFlags,
    pub nparams: u32,
    pub length: u32,
    pub name: u32,
    pub span: (u32, u32),
    /// Number of scope descriptions of the body.
    pub nscopes: u32,
}

impl FunctionHead {
    pub(crate) fn of(code: &FunctionCode) -> FunctionHead {
        FunctionHead {
            flags: code.flags,
            nparams: code.nparams,
            length: code.length,
            name: code.name,
            span: code.span,
            nscopes: code.scopes.len() as u32,
        }
    }
}

/// A compiled script: every function in it, their names, and the source.
///
/// Function bodies are compiled when first needed (lazy compilation): the
/// whole script is parsed, checked for early errors and compiled once when
/// it is compiled, which fixes every function's head and the name table;
/// then only the top-level code is kept. A body is made again from the
/// source the first time it is needed (`function`), by parsing and
/// analysing the script again (kept for further bodies until the host's
/// piece of work ends, or two collections without use) and compiling that
/// one function, which must give the same head; it is then kept for the
/// life of the script. The third time a script is parsed again, all its
/// remaining bodies are made.
pub struct ScriptCode {
    pub(crate) source: Box<str>,
    /// Function 0 is the top-level code.
    pub(crate) heads: Vec<FunctionHead>,
    bodies: Vec<OnceLock<Box<FunctionCode>>>,
    /// Where the scopes of each function start in a flat per-script
    /// table (`LinkedScript::env_shapes`); one more entry than functions.
    pub(crate) scope_base: Vec<u32>,
    /// Name texts (WTF-8, lone surrogates as three-byte sequences),
    /// concatenated; `name_ends[i]` is where name `i` ends.
    pub(crate) name_bytes: Vec<u8>,
    pub(crate) name_ends: Vec<u32>,
    /// For a module: its requests, imports and exports.
    pub(crate) module: Option<Box<ModuleInfo>>,
    /// How to make the bodies not yet made; `None` when every body is.
    lazy: Option<Mutex<LazyCompile>>,
    /// The script's file name or address, for stack traces.
    file: OnceLock<Box<str>>,
}

/// After this many parses for lazy compilation, a script's remaining
/// bodies are all made at once.
const REBUILDS_BEFORE_ALL: u8 = 3;

/// The lazy-compilation state of a script.
pub(crate) struct LazyCompile {
    pub(crate) kind: crate::compile::LazyKind,
    /// The script parsed and analysed again, while it is being used.
    pub(crate) state: Option<Box<crate::compile::LazyState>>,
    /// Collections since the state was last used.
    pub(crate) idle: u8,
    /// How many times the state was made.
    pub(crate) rebuilds: u8,
    /// A name of the table: the message of a body that cannot be made.
    pub(crate) error_name: u32,
}

impl std::fmt::Debug for ScriptCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptCode")
            .field("functions", &self.heads.len())
            .field("names", &self.name_ends.len())
            .field("lazy", &self.lazy.is_some())
            .finish()
    }
}

impl ScriptCode {
    pub(crate) fn new(
        source: Box<str>,
        functions: Vec<FunctionCode>,
        name_bytes: Vec<u8>,
        name_ends: Vec<u32>,
        module: Option<Box<ModuleInfo>>,
        lazy: Option<LazyCompile>,
    ) -> ScriptCode {
        let heads: Vec<FunctionHead> = functions.iter().map(FunctionHead::of).collect();
        let mut scope_base = Vec::with_capacity(heads.len() + 1);
        let mut total = 0u32;
        for head in &heads {
            scope_base.push(total);
            total = total.saturating_add(head.nscopes);
        }
        scope_base.push(total);
        let keep_all = lazy.is_none();
        let mut bodies: Vec<OnceLock<Box<FunctionCode>>> = functions
            .into_iter()
            .enumerate()
            .map(|(index, mut code)| {
                let cell = OnceLock::new();
                if keep_all || index == 0 {
                    code.shrink();
                    let _ = cell.set(Box::new(code));
                }
                cell
            })
            .collect();
        // Collected in place, the vector would keep the room of the
        // function records it was made from.
        bodies.shrink_to_fit();
        let mut name_bytes = name_bytes;
        let mut name_ends = name_ends;
        name_bytes.shrink_to_fit();
        name_ends.shrink_to_fit();
        ScriptCode {
            source,
            heads,
            bodies,
            scope_base,
            name_bytes,
            name_ends,
            module,
            lazy: lazy.map(Mutex::new),
            file: OnceLock::new(),
        }
    }

    /// The file name given by `Script::set_file_name`.
    pub(crate) fn file_name(&self) -> Option<&str> {
        self.file.get().map(|name| &**name)
    }

    /// The body of function `index` if it has been made.
    pub(crate) fn function_if_compiled(&self, index: u32) -> Option<&FunctionCode> {
        self.bodies.get(index as usize)?.get().map(|body| &**body)
    }

    /// The 1-based line and column (in UTF-16 units) of a source offset.
    pub(crate) fn line_and_column(&self, offset: u32) -> (usize, usize) {
        let mut end = (offset as usize).min(self.source.len());
        while !self.source.is_char_boundary(end) {
            end -= 1;
        }
        let before = &self.source[..end];
        let mut line = 1;
        let mut start = 0;
        for (at, ch) in before.char_indices() {
            if matches!(ch, '\n' | '\u{2028}' | '\u{2029}')
                || (ch == '\r' && !before[at + 1..].starts_with('\n'))
            {
                line += 1;
                start = at + ch.len_utf8();
            }
        }
        let column = before[start..].encode_utf16().count() + 1;
        (line, column)
    }

    /// The head of function `index`.
    #[inline]
    pub(crate) fn head(&self, index: u32) -> Option<&FunctionHead> {
        self.heads.get(index as usize)
    }

    /// The body of function `index`, made now if it has not been yet.
    #[inline]
    pub(crate) fn function(&self, index: u32) -> Option<&FunctionCode> {
        let slot = self.bodies.get(index as usize)?;
        if let Some(body) = slot.get() {
            return Some(body);
        }
        self.make_body(index)
    }

    #[cold]
    #[inline(never)]
    fn make_body(&self, index: u32) -> Option<&FunctionCode> {
        let slot = self.bodies.get(index as usize)?;
        let lazy = self.lazy.as_ref()?;
        let mut guard = lazy.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.get().is_none() {
            let mut code = crate::compile::compile_lazily(self, &mut guard, index);
            code.shrink();
            let _ = slot.set(Box::new(code));
            if guard.rebuilds >= REBUILDS_BEFORE_ALL && guard.state.is_some() {
                // A script that keeps needing new bodies after its state
                // was let go of has every remaining body made now, while
                // the state is there, so it is not parsed again and again.
                for other in 1..self.bodies.len() {
                    if let Some(cell) = self.bodies.get(other)
                        && cell.get().is_none()
                    {
                        let mut code = crate::compile::compile_lazily(self, &mut guard, other as u32);
                        code.shrink();
                        let _ = cell.set(Box::new(code));
                    }
                }
                guard.state = None;
            }
        }
        slot.get().map(|body| &**body)
    }

    /// Makes the body of function `index` now if it has not been made
    /// (for a host that wants to compile ahead, and for measurement).
    /// False if there is no such function.
    pub fn compile_body(&self, index: u32) -> bool {
        self.function(index).is_some()
    }

    /// Whether the body of function `index` has been made.
    pub fn is_compiled(&self, index: u32) -> bool {
        self.bodies
            .get(index as usize)
            .is_some_and(|slot| slot.get().is_some())
    }

    /// Ages the lazy-compilation state, after a collection (`gc`) or when
    /// the host's piece of work ends: the state (about 15 bytes per source
    /// byte) is dropped when work ends, or once it has gone unused for two
    /// collections.
    pub(crate) fn age(&self, gc: bool) {
        if let Some(lazy) = &self.lazy
            && let Ok(mut guard) = lazy.try_lock()
            && guard.state.is_some()
        {
            let stale = if gc {
                guard.idle = guard.idle.saturating_add(1);
                guard.idle >= 2
            } else {
                true
            };
            if stale {
                guard.state = None;
            }
        }
    }

    /// Drops the lazy-compilation state now (bodies made later parse the
    /// script again).
    pub fn release_compile_state(&self) {
        if let Some(lazy) = &self.lazy
            && let Ok(mut guard) = lazy.try_lock()
        {
            guard.state = None;
        }
    }

    /// Bytes the lazy-compilation state holds (the parsed script and its
    /// analysis), 0 when there is none.
    pub fn compile_state_bytes(&self) -> usize {
        match &self.lazy {
            Some(lazy) => match lazy.try_lock() {
                Ok(guard) => guard.state.as_ref().map_or(0, |s| s.heap_bytes()),
                Err(_) => 0,
            },
            None => 0,
        }
    }

    /// The bodies made so far, with their index.
    pub(crate) fn compiled_functions(&self) -> impl Iterator<Item = (usize, &FunctionCode)> {
        self.bodies
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| slot.get().map(|body| (index, &**body)))
    }
}

/// What a module imports and exports (16.2.1.6 Source Text Module Records,
/// its entry lists). Names are indices into the script's name table;
/// `NONE_NAME` marks a namespace import (`import * as`) or `export * as`.
/// Slots are environment slots of the module scope.
#[derive(Clone, Debug, Default)]
pub(crate) struct ModuleInfo {
    /// `[[RequestedModules]]`: specifier and the `type` attribute (or
    /// `NONE_NAME`), each pair once, in source order.
    pub requests: Vec<(u32, u32)>,
    /// Import entries: request, import name, slot of the local binding.
    pub imports: Vec<(u32, u32, u32)>,
    /// Local export entries: export name, slot of the local binding.
    pub local_exports: Vec<(u32, u32)>,
    /// Indirect export entries: export name, request, import name.
    pub indirect_exports: Vec<(u32, u32, u32)>,
    /// Star export entries: requests.
    pub star_exports: Vec<u32>,
    /// `[[HasTLA]]`.
    pub has_tla: bool,
    /// The scope description (of function 0) of the module environment.
    pub env_scope: u32,
}

/// No name: see [`ModuleInfo`].
pub(crate) const NONE_NAME: u32 = u32::MAX;

impl ScriptCode {
    pub(crate) fn name_count(&self) -> usize {
        self.name_ends.len()
    }

    /// The WTF-8 bytes of name `index`.
    pub(crate) fn name(&self, index: u32) -> &[u8] {
        let i = index as usize;
        let Some(&end) = self.name_ends.get(i) else {
            return &[];
        };
        let start = if i == 0 { 0 } else { self.name_ends[i - 1] };
        self.name_bytes
            .get(start as usize..end as usize)
            .unwrap_or(&[])
    }

    /// Bytes of bytecode and tables, for memory accounting.
    pub fn heap_bytes(&self) -> usize {
        let mut total = self.source.len()
            + self.name_bytes.len()
            + self.name_ends.len() * 4
            + self.heads.len()
                * (std::mem::size_of::<FunctionHead>()
                    + std::mem::size_of::<OnceLock<Box<FunctionCode>>>()
                    + 4);
        for (_, f) in self.compiled_functions() {
            total += f.code.len() * 4
                + f.numbers.len() * 8
                + f.handlers.len() * std::mem::size_of::<Handler>()
                + f.sites.len() * 4
                + f.positions.len()
                + f.mapped.len() * 4
                + std::mem::size_of::<FunctionCode>();
        }
        total
    }

    /// What the compiled script keeps, by part, counting the capacity of
    /// every vector: `(part, bytes)` pairs, for diagnostics.
    pub fn memory_parts(&self) -> Vec<(&'static str, usize)> {
        fn cap<T>(v: &Vec<T>) -> usize {
            v.capacity() * std::mem::size_of::<T>()
        }
        let mut parts = vec![
            ("source", self.source.len()),
            ("names", cap(&self.name_bytes) + cap(&self.name_ends)),
            (
                "function heads",
                self.heads.capacity() * std::mem::size_of::<FunctionHead>()
                    + self.bodies.capacity() * std::mem::size_of::<OnceLock<Box<FunctionCode>>>()
                    + self.scope_base.capacity() * 4,
            ),
            (
                "function records",
                self.compiled_functions().count() * std::mem::size_of::<FunctionCode>(),
            ),
            ("compile state", self.compile_state_bytes()),
        ];
        let (mut code, mut numbers, mut handlers, mut scopes, mut sites, mut positions, mut other) =
            (0, 0, 0, 0, 0, 0, 0);
        for (_, f) in self.compiled_functions() {
            code += cap(&f.code);
            numbers += cap(&f.numbers);
            handlers += cap(&f.handlers);
            scopes += cap(&f.scopes)
                + f.scopes.iter().map(|s| cap(&s.bindings)).sum::<usize>();
            sites += cap(&f.sites);
            positions += cap(&f.positions);
            other += cap(&f.templates)
                + cap(&f.regexps)
                + cap(&f.mapped)
                + cap(&f.strict_ranges)
                + f.decls.as_ref().map_or(0, |d| {
                    cap(&d.vars) + cap(&d.functions) + cap(&d.lexical) + cap(&d.annex_functions) + 96
                });
        }
        parts.extend([
            ("bytecode", code),
            ("numbers", numbers),
            ("handlers", handlers),
            ("scopes", scopes),
            ("sites", sites),
            ("positions", positions),
            ("other tables", other),
        ]);
        parts
    }

    /// Number of functions (the top-level code included).
    pub fn function_count(&self) -> usize {
        self.heads.len()
    }

    /// Number of function bodies made so far.
    pub fn compiled_count(&self) -> usize {
        self.compiled_functions().count()
    }

    /// Number of instruction words in the whole script.
    pub fn instruction_words(&self) -> usize {
        self.compiled_functions().map(|(_, f)| f.code.len()).sum()
    }

    /// A listing of the bytecode, for tests and debugging.
    pub fn disassemble(&self) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        for index in 0..self.heads.len() {
            let Some(f) = self.function(index as u32) else {
                continue;
            };
            let name = String::from_utf8_lossy(self.name(f.name)).into_owned();
            let _ = writeln!(
                out,
                "function {index} {name:?}: {} registers, {} parameters, flags {:#x}",
                f.nregs, f.nparams, f.flags.0
            );
            let mut pc = 0;
            while pc < f.code.len() {
                let ins = f.code[pc];
                let opcode = ins_op(ins);
                let name = OP_NAMES.get(opcode as usize).copied().unwrap_or("?");
                let _ = write!(
                    out,
                    "  {pc:5}  {name:<20} {:3} {:3} {:3}",
                    ins_a(ins),
                    ins_b(ins),
                    ins_c(ins)
                );
                if has_ext(opcode) {
                    pc += 1;
                    let ext = f.code.get(pc).copied().unwrap_or(0);
                    let _ = write!(out, "   x={}", ext as i32);
                }
                if opcode == op::Jump || opcode == op::Loop {
                    let _ = write!(out, "   -> {}", pc as i64 + 1 + i64::from(ins_sax(ins)));
                }
                out.push('\n');
                pc += 1;
            }
            for h in &f.handlers {
                let _ = writeln!(
                    out,
                    "  handler {}..{} -> {} (r{})",
                    h.start, h.end, h.target, h.reg
                );
            }
        }
        out
    }
}

/// A compiled script, ready to run in any agent. Cheap to clone.
#[derive(Clone, Debug)]
pub struct Script(pub(crate) Arc<ScriptCode>);

impl Script {
    /// The compiled code, for inspection.
    pub fn code(&self) -> &ScriptCode {
        &self.0
    }

    /// Names the script (its file name or address) for the stack traces
    /// of errors made in it; only the first name given counts.
    pub fn set_file_name(&self, name: &str) {
        let _ = self.0.file.set(name.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_round_trip() {
        let pairs = [(0, 5), (3, 2), (4, 300), (200, 70_000), (100_000, 1), (100_001, u32::MAX)];
        let code = FunctionCode {
            positions: encode_positions(&pairs),
            ..FunctionCode::default()
        };
        assert!(code.positions.len() < pairs.len() * 8);
        for &(pc, offset) in &pairs {
            assert_eq!(code.source_offset(pc), Some(offset));
        }
        assert_eq!(code.source_offset(1), Some(5));
        assert_eq!(code.source_offset(150), Some(300));
        assert_eq!(FunctionCode::default().source_offset(0), None);
    }

    #[test]
    fn encoding_round_trips() {
        let i = abc(op::Add, 1, 2, 255);
        assert_eq!(ins_op(i), op::Add);
        assert_eq!((ins_a(i), ins_b(i), ins_c(i)), (1, 2, 255));
        let i = asbx(op::LoadInt, 7, -32768);
        assert_eq!((ins_a(i), ins_sbx(i)), (7, -32768));
        let i = abx(op::NewClosure, 3, 65535);
        assert_eq!((ins_a(i), ins_bx(i)), (3, 65535));
        for offset in [0, 1, -1, SAX_MAX, SAX_MIN, 12345, -54321] {
            let i = sax(op::Jump, offset);
            assert_eq!(ins_op(i), op::Jump);
            assert_eq!(ins_sax(i), offset);
        }
        assert_eq!(OP_NAMES.len(), op::COUNT as usize);
        assert_eq!(OP_NAMES[op::Unsupported as usize], "unsupported");
    }
}
