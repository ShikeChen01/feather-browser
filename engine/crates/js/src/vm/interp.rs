//! The interpreter loop, calls, exceptions, and the operations that need
//! the frame: environments, `arguments`, iteration, `eval`.
//!
//! `run` executes the topmost frame until it returns to Rust. A call of a
//! compiled function pushes a frame and goes on in the same loop; a return
//! pops one. An exception looks for a handler frame by frame (`unwind`).
//!
//! Register `i` of a frame is `regs[base + i]`. The register file always
//! extends at least 256 registers past the base of the newest frame, so an
//! 8-bit operand can never index outside it.

use super::ic;
use super::native::{Args, NativeKind};
use super::object::Descriptor;
use super::{
    Cx, FRAME_CONSTRUCT, FRAME_DERIVED, FRAME_ENTRY, FRAME_THIS_IN_ENV, Frame, GLOBAL_IN_ENV,
    GLOBAL_SLOT, GLOBAL_WRITABLE, GlobalCache, Intrinsic, JsResult, Termination, Thrown,
};
use crate::bytecode::{
    CodeFlags, FunctionCode, Script, ScriptCode, ins_a, ins_b, ins_bx, ins_c, ins_op, ins_sax,
    ins_sbx, op,
};
use crate::heap::shape::{ATTR_ACCESSOR, ATTR_CONFIGURABLE, ATTR_HIDDEN, ATTR_WRITABLE};
use crate::heap::{
    AGEN_NEXT, AGEN_SUSPENDED_START, AGEN_THROW, F_K1, F_K2, F_LAZY, F_SPARSE, GenState, GeneratorData, Key, Kind,
    PRIV_ACCESSOR, PRIV_FIELD, PRIV_METHOD, PropKey, ResumeKind, SuspendKind, WellKnown,
};
use crate::value::{ObjRef, StrRef, Value, to_int32};
use std::cmp::Ordering;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

/// Registers kept available past the base of a frame, beyond its own.
const HEADROOM: usize = 264;

/// The script whose code is running, kept by the loop so that a call
/// within one script touches no reference count.
type CachedScript = (u32, Arc<ScriptCode>, Arc<[Key]>, GlobalCache, Arc<ic::IcStore>);

/// The parts of the running frame the loop keeps at hand.
struct HotFrame {
    script: u32,
    func: u32,
    pc: u32,
    base: u32,
    env: Value,
    flags: u32,
    realm: u32,
}

/// What a direct `eval` inherits from its caller.
pub(crate) struct EvalCaller {
    pub strict: bool,
    pub in_function: bool,
    pub in_method: bool,
    pub in_derived_constructor: bool,
    pub in_class_field_initializer: bool,
    pub env: Value,
    pub this: Value,
    pub new_target: Value,
    pub callee: Value,
}

impl Cx<'_> {
    // ----- entry -----

    pub(crate) fn run_script_inner(&mut self, script: &Script, realm: u32) -> JsResult<Value> {
        self.enter()?;
        let saved_realm = self.agent.realm;
        let saved_top = self.agent.top;
        self.agent.realm = realm;
        let index = self.agent.link(script, realm);
        let result = self.run_linked_script(index);
        self.agent.realm = saved_realm;
        self.agent.top = saved_top;
        self.leave();
        result
    }

    fn run_linked_script(&mut self, index: u32) -> JsResult<Value> {
        let Some(Some(linked)) = self.agent.scripts.get(index as usize) else {
            return Err(self.internal("script was not linked"));
        };
        let (code, keys) = (Arc::clone(&linked.code), Arc::clone(&linked.keys));
        if code.heads.len() >= 1 << 22 {
            return Err(self.range_error("Script has too many functions"));
        }
        if let Some(decls) = code.function(0).and_then(|f| f.decls.as_deref()) {
            self.global_declaration_instantiation(decls, &keys)?;
        }
        let this = Value::object(self.global_object());
        self.run_top(index, Value::UNDEFINED, this, Value::UNDEFINED)
    }

    /// Runs the top-level code of linked script `index` to completion.
    pub(crate) fn run_top(
        &mut self,
        index: u32,
        env: Value,
        this: Value,
        new_target: Value,
    ) -> JsResult<Value> {
        let Some(Some(linked)) = self.agent.scripts.get(index as usize) else {
            return Err(self.internal("script was not linked"));
        };
        let nregs = linked.code.function(0).map_or(1, |f| f.nregs) as usize;
        let realm = linked.realm;
        let abs = self.agent.top;
        let base = abs + 2;
        if self.agent.frames.len() >= self.agent.limits.max_frames
            || !self.agent.ensure_regs(base + nregs + HEADROOM)
        {
            return Err(self.stack_overflow());
        }
        self.agent.regs[abs] = Value::UNDEFINED;
        self.agent.regs[abs + 1] = this;
        let depth = self.agent.frames.len();
        self.agent.frames.push(Frame {
            script: index,
            func: 0,
            pc: 0,
            base: base as u32,
            env,
            callee: Value::UNDEFINED,
            new_target,
            args: Value::UNDEFINED,
            flags: FRAME_ENTRY,
            realm,
        });
        let result = self.run();
        self.agent.frames.truncate(depth);
        result
    }

    /// Indirect eval (19.2.1.1 PerformEval with `direct` false), and
    /// `$262.evalScript`-like uses: `source` as eval code in the global
    /// scope of the current realm.
    pub(crate) fn indirect_eval(&mut self, source: StrRef) -> JsResult<Value> {
        let text = self.agent.heap.str_lossy(source);
        self.ensure_can_compile_strings("", &text, false)?;
        let script = match crate::compile::compile_eval(&text, crate::EvalContext::default(), &[]) {
            Ok(script) => script,
            Err(error) => return Err(self.compile_error(&error)),
        };
        self.enter()?;
        let saved_top = self.agent.top;
        let realm = self.agent.realm;
        let index = self.agent.link(&script, realm);
        if let Some(Some(linked)) = self.agent.scripts.get_mut(index as usize) {
            linked.module = super::module::SKIP_MODULE;
        }
        let result = self.run_eval_code(index);
        self.agent.top = saved_top;
        self.agent.realm = realm;
        self.leave();
        result
    }

    fn run_eval_code(&mut self, index: u32) -> JsResult<Value> {
        let Some(Some(linked)) = self.agent.scripts.get(index as usize) else {
            return Err(self.internal("script was not linked"));
        };
        let (code, keys) = (Arc::clone(&linked.code), Arc::clone(&linked.keys));
        if let Some(top) = code.function(0)
            && !top.flags.has(CodeFlags::STRICT)
            && let Some(decls) = top.decls.as_deref()
        {
            self.eval_declaration_checks(decls, &keys, Value::UNDEFINED)?;
        }
        let this = Value::object(self.global_object());
        self.run_top(index, Value::UNDEFINED, this, Value::UNDEFINED)
    }

    /// Runs the text of a dynamic function (`new Function(...)`) and
    /// returns the function.
    pub(crate) fn run_dynamic_function(&mut self, script: &Script) -> JsResult<Value> {
        self.enter()?;
        let saved_top = self.agent.top;
        let realm = self.agent.realm;
        let index = self.agent.link(script, realm);
        let this = Value::object(self.global_object());
        let result = self.run_top(index, Value::UNDEFINED, this, Value::UNDEFINED);
        self.agent.top = saved_top;
        self.agent.realm = realm;
        self.leave();
        result
    }

    #[cold]
    pub(crate) fn internal(&mut self, what: &str) -> Thrown {
        self.terminate(Termination::Internal(what.to_string()))
    }

    // ----- calls -----

    #[cold]
    fn class_ctor_without_new(&mut self, realm: u32) -> Thrown {
        let saved = self.agent.realm;
        self.agent.realm = realm;
        let err = self.type_error("Class constructor cannot be invoked without 'new'");
        self.agent.realm = saved;
        err
    }

    #[cold]
    fn not_callable(&mut self, callee: Value, construct: bool) -> Thrown {
        let what = self.display(callee);
        if construct {
            self.type_error(&format!("{what} is not a constructor"))
        } else {
            self.type_error(&format!("{what} is not a function"))
        }
    }

    /// Calls the function in `regs[abs]` with `this` in `regs[abs + 1]`
    /// and `argc` arguments after it; `new_target` makes it a construct.
    /// True: a frame was pushed and the result will arrive in `regs[abs]`
    /// when it returns. False: the call is done and the result is there.
    #[inline(never)]
    pub(crate) fn invoke_at(
        &mut self,
        abs: usize,
        argc: usize,
        new_target: Option<Value>,
    ) -> JsResult<bool> {
        let mut argc = argc;
        let mut new_target = new_target;
        loop {
            let callee = self.agent.regs[abs];
            let Some(function) = callee.as_object() else {
                return Err(self.not_callable(callee, new_target.is_some()));
            };
            let heap = &self.agent.heap;
            let rec = heap.objects[heap.idx(function)];
            match rec.kind() {
                Kind::Closure => {
                    let code = heap.slots.get(rec.slots, 0);
                    let env = heap.slots.get(rec.slots, 1);
                    let Some((script, func)) = code.as_code() else {
                        return Err(self.internal("closure without code"));
                    };
                    let Some(Some(linked)) = self.agent.scripts.get(script as usize) else {
                        return Err(self.internal("closure of an unlinked script"));
                    };
                    let Some(f) = linked.code.function(func) else {
                        return Err(self.internal("closure of a missing function"));
                    };
                    let (flags, nregs, nparams, realm) =
                        (f.flags, f.nregs as usize, f.nparams as usize, linked.realm);
                    if flags.has(CodeFlags::CLASS_CONSTRUCTOR) && new_target.is_none() {
                        return Err(self.class_ctor_without_new(realm));
                    }
                    if new_target.is_some() && !flags.has(CodeFlags::CONSTRUCTOR) {
                        return Err(self.not_callable(callee, true));
                    }
                    let base = abs + 2;
                    if self.agent.frames.len() >= self.agent.limits.max_frames
                        || !self.agent.ensure_regs(base + nregs.max(argc) + HEADROOM)
                    {
                        return Err(self.stack_overflow());
                    }
                    let mut frame_flags = 0;
                    if let Some(target) = new_target {
                        if flags.has(CodeFlags::DERIVED_CONSTRUCTOR) {
                            // Derived class constructor: `this` stays uninitialized until `super()`.
                            self.agent.regs[abs + 1] = Value::UNINIT;
                            frame_flags = FRAME_CONSTRUCT | FRAME_DERIVED;
                        } else {
                            // 10.2.2 [[Construct]]: the new object.
                            let proto = self
                                .prototype_from_constructor(target, Intrinsic::ObjectPrototype)?;
                            let this = self.new_object_with_proto(Value::object(proto));
                            self.agent.regs[abs + 1] = Value::object(this);
                            frame_flags = FRAME_CONSTRUCT;
                        }
                    } else if !flags.has(CodeFlags::STRICT) && !flags.has(CodeFlags::ARROW) {
                        // 10.2.1.2 OrdinaryCallBindThis for sloppy code.
                        let this = self.agent.regs[abs + 1];
                        if this.is_nullish() {
                            let global = self.agent.realms[realm as usize].global;
                            self.agent.regs[abs + 1] = Value::object(global);
                        } else if !this.is_object() {
                            let saved = self.agent.realm;
                            self.agent.realm = realm;
                            let object = self.to_object(this);
                            self.agent.realm = saved;
                            self.agent.regs[abs + 1] = Value::object(object?);
                        }
                    }
                    let regs = &mut self.agent.regs;
                    if argc < nparams {
                        regs[base + argc..base + nparams].fill(Value::UNDEFINED);
                    }
                    let args = if flags.has(CodeFlags::KEEP_ARGUMENTS) {
                        let values = regs[base..base + argc].to_vec();
                        Value::object(self.new_list(&values))
                    } else {
                        Value::UNDEFINED
                    };
                    self.agent.frames.push(Frame {
                        script,
                        func,
                        pc: 0,
                        base: base as u32,
                        env,
                        callee,
                        new_target: new_target.unwrap_or(Value::UNDEFINED),
                        args,
                        flags: frame_flags,
                        realm,
                    });
                    return Ok(true);
                }
                Kind::Native => {
                    let id = heap.slots.get(rec.slots, 0).as_raw().unwrap_or(u32::MAX);
                    let realm = heap.slots.get(rec.slots, 1).as_raw().unwrap_or(0);
                    let Some(&spec) = self.agent.natives.get(id as usize) else {
                        return Err(self.internal("native function without a body"));
                    };
                    match spec.kind {
                        NativeKind::Call if new_target.is_none() => {
                            // f.call(thisArg, ...args): shift everything
                            // down by one and call `f`.
                            let regs = &mut self.agent.regs;
                            regs[abs] = regs[abs + 1];
                            if argc == 0 {
                                regs[abs + 1] = Value::UNDEFINED;
                            } else {
                                regs.copy_within(abs + 2..abs + 2 + argc, abs + 1);
                                argc -= 1;
                            }
                            if !self.is_callable(self.agent.regs[abs]) {
                                // The error is of the realm of `call`.
                                let callee = self.agent.regs[abs];
                                let saved = self.agent.realm;
                                self.agent.realm = realm;
                                let error = self.not_callable(callee, false);
                                self.agent.realm = saved;
                                return Err(error);
                            }
                            continue;
                        }
                        NativeKind::Apply if new_target.is_none() => {
                            // The errors of `apply` are of its own realm.
                            let saved = self.agent.realm;
                            self.agent.realm = realm;
                            let spread = self.spread_apply(abs, argc);
                            self.agent.realm = saved;
                            argc = spread?;
                            continue;
                        }
                        NativeKind::Function | NativeKind::Call | NativeKind::Apply
                            if new_target.is_some() =>
                        {
                            return Err(self.not_callable(callee, true));
                        }
                        _ => {}
                    }
                    let saved_top = self.agent.top;
                    let saved_realm = self.agent.realm;
                    let roots = self.agent.roots.len();
                    self.agent.top = abs + 2 + argc;
                    self.agent.realm = realm;
                    let args = Args {
                        base: (abs + 2) as u32,
                        len: argc as u32,
                        new_target: new_target.unwrap_or(Value::UNDEFINED),
                        callee: function,
                    };
                    let this = self.agent.regs[abs + 1];
                    let result = (spec.func)(self, this, args);
                    self.agent.top = saved_top;
                    self.agent.realm = saved_realm;
                    self.agent.roots.truncate(roots);
                    self.agent.regs[abs] = result?;
                    return Ok(false);
                }
                Kind::Bound => {
                    // 10.4.1: the bound arguments go in front.
                    let target = heap.slots.get(rec.slots, 0);
                    let bound_this = heap.slots.get(rec.slots, 1);
                    let bound = self.list_values(heap.slots.get(rec.slots, 2));
                    if new_target.is_some() && !rec.has(F_K1) {
                        return Err(self.not_callable(callee, true));
                    }
                    let n = bound.len();
                    if !self.agent.ensure_regs(abs + 2 + argc + n + HEADROOM) {
                        return Err(self.stack_overflow());
                    }
                    let regs = &mut self.agent.regs;
                    regs.copy_within(abs + 2..abs + 2 + argc, abs + 2 + n);
                    regs[abs + 2..abs + 2 + n].copy_from_slice(&bound);
                    regs[abs] = target;
                    match new_target {
                        Some(t) if t == callee => new_target = Some(target),
                        Some(_) => {}
                        None => regs[abs + 1] = bound_this,
                    }
                    argc += n;
                    self.agent.top = self.agent.top.max(abs + 2 + argc);
                    continue;
                }
                Kind::Proxy => {
                    return self.invoke_proxy_at(abs, argc, callee, function, new_target);
                }
                _ => return Err(self.not_callable(callee, new_target.is_some())),
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn invoke_proxy_at(
        &mut self,
        abs: usize,
        argc: usize,
        callee: Value,
        function: ObjRef,
        new_target: Option<Value>,
    ) -> JsResult<bool> {
        let rec = *self.agent.heap.rec(function);
        if new_target.is_some() {
            if !rec.has(F_K2) {
                return Err(self.not_callable(callee, true));
            }
        } else if !rec.has(F_K1) {
            return Err(self.not_callable(callee, false));
        }
        let saved_top = self.agent.top;
        let saved_realm = self.agent.realm;
        let roots = self.agent.roots.len();
        self.agent.top = abs + 2 + argc;
        let this = self.agent.regs[abs + 1];
        let call_args = self.agent.regs[abs + 2..abs + 2 + argc].to_vec();
        let result = match new_target {
            Some(nt) => self.proxy_construct(function, &call_args, nt),
            None => self.proxy_call(function, this, &call_args),
        };
        self.agent.top = saved_top;
        self.agent.realm = saved_realm;
        self.agent.roots.truncate(roots);
        self.agent.regs[abs] = result?;
        Ok(false)
    }

    /// `Function.prototype.apply` in place: turns `apply(thisArg, array)`
    /// at `abs` into a call of the function with the array's elements.
    /// Returns the new argument count.
    fn spread_apply(&mut self, abs: usize, argc: usize) -> JsResult<usize> {
        let regs = &mut self.agent.regs;
        let function = regs[abs + 1];
        let this_arg = if argc > 0 {
            regs[abs + 2]
        } else {
            Value::UNDEFINED
        };
        let array = if argc > 1 {
            regs[abs + 3]
        } else {
            Value::UNDEFINED
        };
        if !self.is_callable(function) {
            return Err(self.not_callable(function, false));
        }
        let regs = &mut self.agent.regs;
        regs[abs] = function;
        regs[abs + 1] = this_arg;
        if array.is_nullish() {
            return Ok(0);
        }
        let Some(object) = array.as_object() else {
            return Err(self.type_error("Second argument of apply must be an object"));
        };
        let mark = self.roots_mark();
        self.root(array);
        let result = self.spread_array_like(abs, object, array);
        self.reset_roots(mark);
        result
    }

    /// CreateListFromArrayLike straight into the registers after `abs + 1`.
    fn spread_array_like(&mut self, abs: usize, object: ObjRef, array: Value) -> JsResult<usize> {
        let length = self.length_of(object)?;
        if length > self.agent.limits.max_registers as u64
            || !self.agent.ensure_regs(abs + 2 + length as usize + HEADROOM)
        {
            return Err(self.stack_overflow());
        }
        let length = length as usize;
        let heap = &self.agent.heap;
        let i = heap.idx(object);
        if heap.objects[i].kind() == Kind::Array
            && !heap.objects[i].has(F_SPARSE)
            && heap.dense(i).iter().all(|v| !v.is_hole())
            && heap.dense(i).len() == length
        {
            let values = heap.dense(i).to_vec();
            self.agent.regs[abs + 2..abs + 2 + length].copy_from_slice(&values);
            self.agent.top = self.agent.top.max(abs + 2 + length);
            return Ok(length);
        }
        for index in 0..length {
            let value = self.get(object, PropKey::Index(index as u32), array)?;
            self.agent.regs[abs + 2 + index] = value;
            self.agent.top = self.agent.top.max(abs + 3 + index);
            self.tick()?;
        }
        Ok(length)
    }

    /// Looks for a handler of the pending exception. True: the frame on
    /// top is ready to go on at the handler. False: every frame of this
    /// run was popped.
    #[inline(never)]
    fn unwind(&mut self) -> bool {
        loop {
            let Some(frame) = self.agent.frames.last().copied() else {
                return false;
            };
            let at = frame.pc.saturating_sub(1);
            let handler = self
                .agent
                .scripts
                .get(frame.script as usize)
                .and_then(|s| s.as_ref())
                .and_then(|s| s.code.function(frame.func))
                .and_then(|f| f.handlers.iter().find(|h| h.start <= at && at < h.end))
                .copied();
            if let Some(h) = handler {
                let value = self.take_exception();
                self.agent.regs[frame.base as usize + h.reg as usize] = value;
                if let Some(top) = self.agent.frames.last_mut() {
                    top.pc = h.target;
                }
                return true;
            }
            self.agent.frames.pop();
            if frame.flags & FRAME_ENTRY != 0 {
                return false;
            }
        }
    }

    /// Pops the frames of this run without running handlers.
    fn unwind_all(&mut self) {
        while let Some(frame) = self.agent.frames.pop() {
            if frame.flags & FRAME_ENTRY != 0 {
                break;
            }
        }
    }

    // ----- the loop -----

    /// Runs the frame on top (an entry frame) until it returns.
    pub(crate) fn run(&mut self) -> JsResult<Value> {
        if self.agent.heap.stress {
            self.run_loop::<true>()
        } else {
            self.run_loop::<false>()
        }
    }

    fn run_loop<const STRESS: bool>(&mut self) -> JsResult<Value> {
        let entry_realm = self.agent.realm;
        let mut cached: Option<CachedScript> = None;
        'frame: loop {
            let Some(fi) = self.agent.frames.len().checked_sub(1) else {
                return Err(self.internal("no frame to run"));
            };
            // Field by field, the widths the frame was written with: copying
            // the record whole reads what was stored a moment ago in
            // different pieces, which the processor cannot forward.
            let frame = {
                let live = &self.agent.frames[fi];
                HotFrame {
                    script: live.script,
                    func: live.func,
                    pc: live.pc,
                    base: live.base,
                    env: live.env,
                    flags: live.flags,
                    realm: live.realm,
                }
            };
            if cached.as_ref().map(|c| c.0) != Some(frame.script) {
                let Some(Some(linked)) = self.agent.scripts.get(frame.script as usize) else {
                    self.unwind_all();
                    return Err(self.internal("frame of an unlinked script"));
                };
                cached = Some((
                    frame.script,
                    Arc::clone(&linked.code),
                    Arc::clone(&linked.keys),
                    Arc::clone(&linked.globals),
                    Arc::clone(&linked.ics),
                ));
            }
            let Some((_, script, keys, globals, ics)) = cached.as_ref() else {
                return Err(self.internal("no script"));
            };
            let Some(f) = script.function(frame.func) else {
                self.unwind_all();
                return Err(self.internal("frame of a missing function"));
            };
            let code = &f.code[..];
            // The function's inline caches (`ic`): none until its sites
            // have missed a few times. Looked up at the first property
            // access of the frame, so that a call that makes none (a
            // small function, the return to one) pays nothing for them.
            let mut ic: &[std::sync::atomic::AtomicU32] = &[];
            let mut ic_looked = false;
            let base = frame.base as usize;
            let nregs = f.nregs as usize;
            let fn_strict = f.flags.has(CodeFlags::STRICT);
            let has_strict_ranges = f.flags.has(CodeFlags::HAS_STRICT_RANGES);
            let mut pc = frame.pc as usize;
            let mut env = frame.env;
            self.agent.top = base + nregs;
            self.agent.realm = frame.realm;

            macro_rules! is_strict {
                () => {
                    fn_strict || (has_strict_ranges && f.is_strict_pc(pc as u32))
                };
            }

            macro_rules! reg {
                ($i:expr) => {
                    self.agent.regs[base + $i]
                };
            }
            macro_rules! ext {
                () => {{
                    let x = code.get(pc).copied().unwrap_or(0);
                    pc += 1;
                    x
                }};
            }
            macro_rules! key {
                ($x:expr) => {
                    keys.get($x as usize).copied().unwrap_or(Key(0))
                };
            }
            macro_rules! site {
                () => {{
                    let x = ext!();
                    key!(f.sites.get(x as usize).copied().unwrap_or(0))
                }};
            }
            macro_rules! jump {
                ($offset:expr) => {
                    pc = (pc as i64 + i64::from($offset)) as usize
                };
            }
            macro_rules! set_env {
                ($value:expr) => {{
                    env = $value;
                    self.agent.frames[fi].env = env;
                }};
            }

            let thrown: Thrown = 'run: loop {
                macro_rules! tri {
                    ($e:expr) => {
                        match $e {
                            Ok(v) => v,
                            Err(e) => break 'run e,
                        }
                    };
                }
                macro_rules! numeric {
                    ($a:expr, $x:expr, $y:expr, |$p:ident, $q:ident| $body:expr, $bi:expr) => {{
                        reg!($a) = match ($x.as_number(), $y.as_number()) {
                            (Some($p), Some($q)) => Value::number($body),
                            _ => tri!(self.numeric_binary(
                                $x,
                                $y,
                                |$p, $q| Value::number($body),
                                $bi
                            )),
                        };
                    }};
                }
                macro_rules! int32 {
                    ($a:expr, $x:expr, $y:expr, |$p:ident, $q:ident| $body:expr, $bi:expr) => {{
                        reg!($a) = match ($x.as_int(), $y.as_int()) {
                            (Some($p), Some($q)) => $body,
                            _ => tri!(self.numeric_binary(
                                $x,
                                $y,
                                |lx, ly| {
                                    let ($p, $q) = (to_int32(lx), to_int32(ly));
                                    $body
                                },
                                $bi
                            )),
                        };
                    }};
                }

                if STRESS && self.agent.heap.gc_pending {
                    self.collect_now();
                }
                let Some(&ins) = code.get(pc) else {
                    break 'run self.internal("ran off the end of a function");
                };
                pc += 1;
                let a = ins_a(ins);
                let b = ins_b(ins);
                let c = ins_c(ins);
                match ins_op(ins) {
                    op::Nop | op::Debugger => {}
                    op::Move => reg!(a) = reg!(b),
                    op::LoadUndef => reg!(a) = Value::UNDEFINED,
                    op::LoadNull => reg!(a) = Value::NULL,
                    op::LoadTrue => reg!(a) = Value::TRUE,
                    op::LoadFalse => reg!(a) = Value::FALSE,
                    op::LoadUninit => reg!(a) = Value::UNINIT,
                    op::LoadHole => reg!(a) = Value::HOLE,
                    op::LoadInt => reg!(a) = Value::int(ins_sbx(ins)),
                    op::LoadNum => {
                        let n = f.numbers.get(ins_bx(ins)).copied().unwrap_or(f64::NAN);
                        reg!(a) = Value::number(n);
                    }
                    op::LoadStr => {
                        let k = key!(ext!());
                        reg!(a) = self.agent.heap.key_value(k);
                    }
                    op::LoadBigInt => {
                        let k = key!(ext!());
                        reg!(a) = tri!(self.load_bigint(k));
                    }
                    op::LoadThis => {
                        let raw = self.agent.regs[base - 1];
                        reg!(a) = if b == 0 && self.agent.frames[fi].flags & FRAME_THIS_IN_ENV != 0
                        {
                            match raw.as_object() {
                                Some(e) => self.agent.heap.slot(e, 1),
                                None => Value::UNINIT,
                            }
                        } else {
                            raw
                        };
                    }
                    op::LoadGlobalThis => {
                        reg!(a) = Value::object(self.agent.realms[frame.realm as usize].global);
                    }
                    op::LoadCallee => reg!(a) = self.agent.frames[fi].callee,
                    op::LoadNewTarget => reg!(a) = self.agent.frames[fi].new_target,
                    op::CheckTdz => {
                        let k = key!(ext!());
                        if reg!(a).is_uninit() {
                            break 'run self.uninitialized(k);
                        }
                    }
                    op::ThrowConst => {
                        let k = key!(ext!());
                        break 'run self.constant_assignment(k);
                    }
                    op::ThrowRef => {
                        break 'run self.reference_error("Invalid assignment target");
                    }
                    op::GetEnv => {
                        let heap = &self.agent.heap;
                        let mut e = env;
                        for _ in 0..b {
                            e = match e.as_object() {
                                Some(o) => heap.slot(o, 0),
                                None => Value::UNDEFINED,
                            };
                        }
                        let value = match e.as_object() {
                            Some(o) => heap.slot(o, c + 1),
                            None => Value::UNDEFINED,
                        };
                        reg!(a) = value;
                    }
                    op::SetEnv => {
                        let value = reg!(a);
                        let heap = &mut self.agent.heap;
                        let mut e = env;
                        for _ in 0..b {
                            e = match e.as_object() {
                                Some(o) => heap.slot(o, 0),
                                None => Value::UNDEFINED,
                            };
                        }
                        if let Some(o) = e.as_object() {
                            heap.set_slot(o, c + 1, value);
                        }
                    }
                    op::GetEnvX | op::SetEnvX => {
                        let x = ext!();
                        let (hops, slot) = (x >> 20, (x & 0xF_FFFF) as usize);
                        let heap = &mut self.agent.heap;
                        let mut e = env;
                        for _ in 0..hops {
                            e = match e.as_object() {
                                Some(o) => heap.slot(o, 0),
                                None => Value::UNDEFINED,
                            };
                        }
                        if ins_op(ins) == op::GetEnvX {
                            let value = match e.as_object() {
                                Some(o) => heap.slot(o, slot + 1),
                                None => Value::UNDEFINED,
                            };
                            reg!(a) = value;
                        } else if let Some(o) = e.as_object() {
                            let value = self.agent.regs[base + a];
                            self.agent.heap.set_slot(o, slot + 1, value);
                        }
                    }
                    op::PushEnv => {
                        let scope = ins_bx(ins);
                        let Some(desc) = f.scopes.get(scope) else {
                            break 'run self.internal("missing scope description");
                        };
                        let cached_shape = self
                            .agent
                            .scripts
                            .get(frame.script as usize)
                            .and_then(|s| s.as_ref())
                            .map_or(0, |s| s.env_shape(frame.func, scope));
                        let shape = if cached_shape != 0 {
                            cached_shape
                        } else {
                            let shape = self.env_shape(desc, keys);
                            if let Some(Some(linked)) =
                                self.agent.scripts.get_mut(frame.script as usize)
                            {
                                linked.set_env_shape(frame.func, scope, shape);
                            }
                            shape
                        };
                        let e = self.new_env(shape, desc, env);
                        set_env!(Value::object(e));
                    }
                    op::PopEnv => {
                        let parent = match env.as_object() {
                            Some(o) => self.agent.heap.slot(o, 0),
                            None => Value::UNDEFINED,
                        };
                        set_env!(parent);
                    }
                    op::CloneEnv => {
                        if let Some(o) = env.as_object() {
                            let copy = self.clone_env(o);
                            set_env!(Value::object(copy));
                        }
                    }
                    op::SaveEnv => reg!(a) = env,
                    op::RestoreEnv => set_env!(reg!(a)),
                    op::PushWith => {
                        let object = tri!(self.to_object(reg!(a)));
                        let record = self.new_object_of(Kind::WithEnv, Value::NULL, 2);
                        let heap = &mut self.agent.heap;
                        heap.set_slot(record, 0, env);
                        heap.set_slot(record, 1, Value::object(object));
                        set_env!(Value::object(record));
                    }
                    op::GetGlobal | op::GetGlobalT => {
                        let x = ext!() as usize;
                        let cache = globals.get(x);
                        let word = cache.map_or(0, |c| c.load(Relaxed));
                        let heap = &self.agent.heap;
                        let mut found = None;
                        if (word >> 32) as u32 == heap.epoch && word != 0 {
                            let realm = &self.agent.realms[frame.realm as usize];
                            let holder = if word & GLOBAL_IN_ENV != 0 {
                                realm.global_env
                            } else {
                                realm.global
                            };
                            let slots = heap.objects[heap.idx(holder)].slots;
                            let value = heap.slots.get(slots, (word & GLOBAL_SLOT) as usize);
                            if !value.is_internal() {
                                found = Some(value);
                            }
                        }
                        reg!(a) = match found {
                            Some(value) => value,
                            None => {
                                let typeof_ = ins_op(ins) == op::GetGlobalT;
                                tri!(self.get_global(key!(x), typeof_, cache))
                            }
                        };
                    }
                    op::SetGlobal => {
                        let x = ext!() as usize;
                        let cache = globals.get(x);
                        let word = cache.map_or(0, |c| c.load(Relaxed));
                        let value = reg!(a);
                        let heap = &mut self.agent.heap;
                        let mut done = false;
                        if (word >> 32) as u32 == heap.epoch && word & GLOBAL_WRITABLE != 0 {
                            let realm = &self.agent.realms[frame.realm as usize];
                            let holder = if word & GLOBAL_IN_ENV != 0 {
                                realm.global_env
                            } else {
                                realm.global
                            };
                            let i = heap.idx(holder);
                            let slot = (word & GLOBAL_SLOT) as usize;
                            if !heap.slots.get(heap.objects[i].slots, slot).is_internal() {
                                heap.set_slot_at(i, slot, value);
                                done = true;
                            }
                        }
                        if !done {
                            tri!(self.set_global(key!(x), value, is_strict!(), cache));
                        }
                    }
                    op::InitGlobal => {
                        let k = key!(ext!());
                        self.init_global(k, reg!(a));
                    }
                    op::GetName => {
                        let k = key!(ext!());
                        reg!(a) = tri!(self.get_name(env, k, false, is_strict!())).0;
                    }
                    op::GetNameT => {
                        let k = key!(ext!());
                        reg!(a) = tri!(self.get_name(env, k, true, is_strict!())).0;
                    }
                    op::GetNameCall => {
                        let k = key!(ext!());
                        let (value, this) = tri!(self.get_name(env, k, false, is_strict!()));
                        reg!(a) = value;
                        reg!(a + 1) = this;
                    }
                    op::SetName => {
                        let k = key!(ext!());
                        tri!(self.set_name(env, k, reg!(a), is_strict!()));
                    }
                    op::ResolveName => {
                        let k = key!(ext!());
                        reg!(a) = tri!(self.resolve_name(env, k));
                    }
                    op::PutName => {
                        let k = key!(ext!());
                        tri!(self.put_name(reg!(b), k, reg!(a), is_strict!()));
                    }
                    op::GetNameFrom => {
                        let k = key!(ext!());
                        reg!(a) = tri!(self.get_name_from(reg!(b), k, is_strict!()));
                    }
                    op::DeleteName => {
                        let k = key!(ext!());
                        reg!(a) = Value::boolean(tri!(self.delete_name(env, k)));
                    }
                    op::DeclareVar => {
                        let k = key!(ext!());
                        let is_eval = f.flags.has(CodeFlags::EVAL);
                        tri!(self.declare_var(env, k, b, reg!(a), is_eval));
                    }
                    op::RequireCoercible => {
                        if reg!(a).is_nullish() {
                            let what = self.display(reg!(a));
                            break 'run self
                                .type_error(&format!("Cannot convert {what} to object"));
                        }
                    }
                    op::GetField => {
                        let x = ext!() as usize;
                        let base_value = reg!(b);
                        if ic.is_empty() && !ic_looked {
                            ic_looked = true;
                            ic = ics.function(frame.func).map_or(&[], ic::FnIc::table);
                        }
                        if let Some(value) = ic::get(&self.agent.heap, ic, x, base_value) {
                            reg!(a) = value;
                        } else {
                            let k = key!(f.sites.get(x).copied().unwrap_or(0));
                            reg!(a) = tri!(self.get_field(base_value, k));
                            if let Some(o) = base_value.as_object() {
                                let fn_ic = ics.function_or_make(frame.func);
                                if let Some(table) = fn_ic.and_then(|c| c.warm(f.sites.len())) {
                                    ic = table;
                                    let is_length = k == self.agent.names.length;
                                    ic::fill_get(&self.agent.heap, table, x, o, k, is_length);
                                }
                            }
                        }
                    }
                    op::SetField => {
                        let x = ext!() as usize;
                        let (base_value, value) = (reg!(a), reg!(b));
                        if ic.is_empty() && !ic_looked {
                            ic_looked = true;
                            ic = ics.function(frame.func).map_or(&[], ic::FnIc::table);
                        }
                        if !ic::set(&mut self.agent.heap, ic, x, base_value, value) {
                            let k = key!(f.sites.get(x).copied().unwrap_or(0));
                            let before = base_value.as_object().map(|o| {
                                let rec = self.agent.heap.rec(o);
                                (rec.shape, rec.ic_kind())
                            });
                            tri!(self.put_field(base_value, k, value, is_strict!()));
                            if let (Some(o), Some(before)) = (base_value.as_object(), before) {
                                let fn_ic = ics.function_or_make(frame.func);
                                if let Some(table) = fn_ic.and_then(|c| c.warm(f.sites.len())) {
                                    ic = table;
                                    let is_length = k == self.agent.names.length;
                                    ic::fill_set(&self.agent.heap, table, x, o, k, is_length, before);
                                }
                            }
                        }
                    }
                    op::GetIndex => {
                        reg!(a) = tri!(self.get_index(reg!(b), reg!(c)));
                    }
                    op::SetIndex => {
                        tri!(self.put_index(reg!(a), reg!(b), reg!(c), is_strict!()));
                    }
                    op::DeleteField => {
                        let k = site!();
                        reg!(a) = tri!(self.delete_value(reg!(b), PropKey::Key(k), is_strict!()));
                    }
                    op::DeleteIndex => {
                        let base_value = reg!(b);
                        if base_value.is_nullish() {
                            let what = self.display(base_value);
                            break 'run self
                                .type_error(&format!("Cannot convert {what} to object"));
                        }
                        let k = tri!(self.to_property_key(reg!(c)));
                        reg!(a) = tri!(self.delete_value(base_value, k, is_strict!()));
                    }
                    op::DefineField => {
                        let k = site!();
                        if let Some(o) = reg!(a).as_object() {
                            tri!(self.create_data_property(o, PropKey::Key(k), reg!(b)));
                        }
                    }
                    op::DefineIndex => {
                        if let Some(o) = reg!(a).as_object() {
                            let k = tri!(self.to_property_key(reg!(b)));
                            tri!(self.create_data_property(o, k, reg!(c)));
                        }
                    }
                    op::DefineGetter | op::DefineSetter => {
                        if let Some(o) = reg!(a).as_object() {
                            let k = tri!(self.to_property_key(reg!(b)));
                            let function = Some(reg!(c));
                            let mut desc = Descriptor {
                                enumerable: Some(true),
                                configurable: Some(true),
                                ..Descriptor::default()
                            };
                            if ins_op(ins) == op::DefineGetter {
                                desc.get = function;
                            } else {
                                desc.set = function;
                            }
                            tri!(self.define_own_property(o, k, &desc));
                        }
                    }
                    op::SetFunctionName => {
                        self.set_function_name(reg!(a), reg!(b), c);
                    }
                    op::SetProto => {
                        let proto = reg!(b);
                        if let Some(o) = reg!(a).as_object()
                            && (proto.is_object() || proto.is_null())
                        {
                            tri!(self.set_prototype_of(o, proto));
                        }
                    }
                    op::GetTemplate => {
                        let site = ins_bx(ins) as u32;
                        reg!(a) = tri!(self.template_object(frame.script, frame.func, site));
                    }
                    op::NewRegExp | op::NewRegExpX => {
                        let site = if ins_op(ins) == op::NewRegExp {
                            ins_bx(ins) as u32
                        } else {
                            ext!()
                        };
                        reg!(a) = tri!(crate::builtins::regexp::from_literal(
                            self,
                            frame.script,
                            frame.func,
                            site,
                        ));
                    }
                    op::CopyDataProps => {
                        let mark = self.roots_mark();
                        // C: one more than the register of the array of keys
                        // to leave out (an object rest element), or 0.
                        let excluded = if c == 0 {
                            Value::UNDEFINED
                        } else {
                            reg!(c - 1)
                        };
                        let result = self.copy_data_properties(reg!(a), reg!(b), excluded);
                        self.reset_roots(mark);
                        tri!(result);
                    }
                    op::ToPropertyKey => {
                        reg!(a) = tri!(self.property_key_value(reg!(b)));
                    }
                    op::ToNumeric => reg!(a) = tri!(self.to_numeric(reg!(b))),
                    op::ToString => {
                        reg!(a) = Value::string(tri!(self.to_string(reg!(b))));
                    }
                    op::NewObject => reg!(a) = Value::object(self.new_object()),
                    op::NewArray => {
                        reg!(a) = Value::object(self.new_array(ins_bx(ins)));
                    }
                    op::ArrayPush => {
                        if let Some(array) = reg!(a).as_object() {
                            let value = reg!(b);
                            let heap = &mut self.agent.heap;
                            let i = heap.idx(array);
                            let len = heap.array_len(i);
                            if value.is_hole() {
                                if heap.objects[i].has(F_SPARSE) {
                                    heap.make_sparse(i).length = len + 1;
                                } else {
                                    heap.dense_set_len(i, len + 1);
                                }
                            } else {
                                heap.element_store(i, len, value, crate::heap::shape::ATTR_DEFAULT);
                            }
                        }
                    }
                    op::ArraySpread => {
                        let mark = self.roots_mark();
                        let result = self.array_spread(reg!(a), reg!(b));
                        self.reset_roots(mark);
                        tri!(result);
                    }
                    op::NewClosure | op::NewClosureX => {
                        let func = if ins_op(ins) == op::NewClosure {
                            ins_bx(ins) as u32
                        } else {
                            ext!()
                        };
                        let head_flags = script.head(func).map_or(CodeFlags(0), |h| h.flags);
                        let is_gen = head_flags.has(CodeFlags::GENERATOR)
                            && !head_flags.has(CodeFlags::ASYNC);
                        let is_async = head_flags.has(CodeFlags::ASYNC)
                            && !head_flags.has(CodeFlags::GENERATOR);
                        let is_async_gen = head_flags.has(CodeFlags::ASYNC)
                            && head_flags.has(CodeFlags::GENERATOR);
                        let shape = if is_gen {
                            self.generator_closure_shape(frame.realm)
                        } else if is_async {
                            self.async_closure_shape(frame.realm)
                        } else if is_async_gen {
                            self.async_gen_closure_shape(frame.realm)
                        } else {
                            self.agent.realms[frame.realm as usize].shapes.closure
                        };
                        let heap = &mut self.agent.heap;
                        let closure = heap.alloc_object(Kind::Closure, shape, 3);
                        let i = heap.idx(closure);
                        heap.set_slot_at(i, 0, Value::code(frame.script, func));
                        heap.set_slot_at(i, 1, env);
                        heap.objects[i].set_flag(F_LAZY);
                        reg!(a) = Value::object(closure);
                    }

                    op::Add => {
                        let (x, y) = (reg!(b), reg!(c));
                        reg!(a) = if let (Some(i), Some(j)) = (x.as_int(), y.as_int()) {
                            match i.checked_add(j) {
                                Some(sum) => Value::int(sum),
                                None => Value::double(f64::from(i) + f64::from(j)),
                            }
                        } else if let (Some(p), Some(q)) = (x.as_number(), y.as_number()) {
                            Value::number(p + q)
                        } else {
                            tri!(self.add(x, y))
                        };
                    }
                    op::AddI | op::SubI => {
                        let x = reg!(b);
                        let imm = i32::from(c as u8 as i8);
                        let imm = if ins_op(ins) == op::AddI { imm } else { -imm };
                        reg!(a) = if let Some(i) = x.as_int() {
                            match i.checked_add(imm) {
                                Some(sum) => Value::int(sum),
                                None => Value::double(f64::from(i) + f64::from(imm)),
                            }
                        } else if ins_op(ins) == op::AddI {
                            match x.as_number() {
                                Some(p) => Value::number(p + f64::from(imm)),
                                None => tri!(self.add(x, Value::int(imm))),
                            }
                        } else {
                            // `x - n` as written: `-0 - 0` is `-0`.
                            Value::number(tri!(self.to_number(x)) - f64::from(-imm))
                        };
                    }
                    op::Sub => {
                        let (x, y) = (reg!(b), reg!(c));
                        if let (Some(i), Some(j)) = (x.as_int(), y.as_int()) {
                            reg!(a) = match i.checked_sub(j) {
                                Some(d) => Value::int(d),
                                None => Value::double(f64::from(i) - f64::from(j)),
                            };
                        } else {
                            numeric!(a, x, y, |p, q| p - q, feather_bigint::BigInt::sub);
                        }
                    }
                    op::Mul => {
                        let (x, y) = (reg!(b), reg!(c));
                        if let (Some(i), Some(j)) = (x.as_int(), y.as_int())
                            && let Some(product) = i.checked_mul(j)
                            && (product != 0 || (i >= 0 && j >= 0))
                        {
                            reg!(a) = Value::int(product);
                        } else {
                            numeric!(a, x, y, |p, q| p * q, feather_bigint::BigInt::mul);
                        }
                    }
                    op::Div => {
                        let (x, y) = (reg!(b), reg!(c));
                        numeric!(a, x, y, |p, q| p / q, feather_bigint::BigInt::div);
                    }
                    op::Mod => {
                        let (x, y) = (reg!(b), reg!(c));
                        if let (Some(i), Some(j)) = (x.as_int(), y.as_int())
                            && i >= 0
                            && j > 0
                        {
                            reg!(a) = Value::int(i % j);
                        } else {
                            numeric!(a, x, y, |p, q| p % q, feather_bigint::BigInt::rem);
                        }
                    }
                    op::Exp => {
                        let (x, y) = (reg!(b), reg!(c));
                        numeric!(a, x, y, |p, q| power(p, q), feather_bigint::BigInt::pow);
                    }
                    op::BitAnd => {
                        let (x, y) = (reg!(b), reg!(c));
                        int32!(a, x, y, |p, q| Value::int(p & q), feather_bigint::BigInt::bitand);
                    }
                    op::BitOr => {
                        let (x, y) = (reg!(b), reg!(c));
                        int32!(a, x, y, |p, q| Value::int(p | q), feather_bigint::BigInt::bitor);
                    }
                    op::BitXor => {
                        let (x, y) = (reg!(b), reg!(c));
                        int32!(a, x, y, |p, q| Value::int(p ^ q), feather_bigint::BigInt::bitxor);
                    }
                    op::Shl => {
                        let (x, y) = (reg!(b), reg!(c));
                        int32!(
                            a,
                            x,
                            y,
                            |p, q| Value::int(p.wrapping_shl(q as u32 & 31)),
                            feather_bigint::BigInt::shl
                        );
                    }
                    op::Shr => {
                        let (x, y) = (reg!(b), reg!(c));
                        int32!(
                            a,
                            x,
                            y,
                            |p, q| Value::int(p >> (q as u32 & 31)),
                            feather_bigint::BigInt::shr
                        );
                    }
                    op::UShr => {
                        let (x, y) = (reg!(b), reg!(c));
                        reg!(a) = match (x.as_int(), y.as_int()) {
                            (Some(p), Some(q)) => Value::from_u32((p as u32) >> (q as u32 & 31)),
                            _ => tri!(self.numeric_ushr(x, y)),
                        };
                    }
                    op::Eq => {
                        let (x, y) = (reg!(b), reg!(c));
                        reg!(a) = Value::boolean(tri!(self.loose_equals(x, y)));
                    }
                    op::Ne => {
                        let (x, y) = (reg!(b), reg!(c));
                        reg!(a) = Value::boolean(!tri!(self.loose_equals(x, y)));
                    }
                    op::StrictEq => {
                        let (x, y) = (reg!(b), reg!(c));
                        reg!(a) = Value::boolean(self.strict_equals(x, y));
                    }
                    op::StrictNe => {
                        let (x, y) = (reg!(b), reg!(c));
                        reg!(a) = Value::boolean(!self.strict_equals(x, y));
                    }
                    op::Lt | op::Le | op::Gt | op::Ge => {
                        let (x, y) = (reg!(b), reg!(c));
                        let order = if let (Some(i), Some(j)) = (x.as_int(), y.as_int()) {
                            Some(i.cmp(&j))
                        } else {
                            tri!(self.compare(x, y))
                        };
                        reg!(a) = Value::boolean(holds(ins_op(ins) - op::Lt, order));
                    }
                    op::JumpIfNotLt | op::JumpIfNotLe | op::JumpIfNotGt | op::JumpIfNotGe => {
                        let offset = ext!() as i32;
                        let (x, y) = (reg!(b), reg!(c));
                        let order = if let (Some(i), Some(j)) = (x.as_int(), y.as_int()) {
                            Some(i.cmp(&j))
                        } else {
                            tri!(self.compare(x, y))
                        };
                        if !holds(ins_op(ins) - op::JumpIfNotLt, order) {
                            jump!(offset);
                        }
                    }
                    op::In => {
                        let (x, y) = (reg!(b), reg!(c));
                        let Some(o) = y.as_object() else {
                            break 'run self.type_error(
                                "Cannot use 'in' operator to search for a key in a non-object",
                            );
                        };
                        let k = tri!(self.to_property_key(x));
                        reg!(a) = Value::boolean(tri!(self.has_property(o, k)));
                    }
                    op::InstanceOf => {
                        let (x, y) = (reg!(b), reg!(c));
                        reg!(a) = Value::boolean(tri!(self.instance_of(x, y)));
                    }
                    op::Neg => {
                        let x = reg!(b);
                        reg!(a) = match x.as_int() {
                            Some(i) if i != 0 && i != i32::MIN => Value::int(-i),
                            _ => tri!(self.numeric_neg(x)),
                        };
                    }
                    op::Plus => {
                        let x = reg!(b);
                        reg!(a) = if x.is_number() {
                            x
                        } else {
                            Value::number(tri!(self.to_number(x)))
                        };
                    }
                    op::Not => reg!(a) = Value::boolean(!self.to_boolean(reg!(b))),
                    op::BitNot => {
                        let x = reg!(b);
                        reg!(a) = match x.as_int() {
                            Some(i) => Value::int(!i),
                            None => tri!(self.numeric_bitnot(x)),
                        };
                    }
                    op::Typeof => reg!(a) = self.type_of(reg!(b)),
                    op::Inc | op::Dec => {
                        let x = reg!(b);
                        let step = if ins_op(ins) == op::Inc { 1 } else { -1 };
                        reg!(a) = match x.as_int() {
                            Some(i) => match i.checked_add(step) {
                                Some(n) => Value::int(n),
                                None => Value::double(f64::from(i) + f64::from(step)),
                            },
                            None => tri!(self.numeric_step(x, step)),
                        };
                    }

                    op::Jump => jump!(ins_sax(ins)),
                    op::Loop => {
                        self.agent.budget -= 1;
                        if self.agent.budget <= 0 || self.agent.heap.gc_pending {
                            tri!(self.safepoint());
                        }
                        jump!(ins_sax(ins));
                    }
                    op::JumpIfTrue => {
                        let offset = ext!() as i32;
                        if self.to_boolean(reg!(a)) {
                            jump!(offset);
                        }
                    }
                    op::JumpIfFalse => {
                        let offset = ext!() as i32;
                        if !self.to_boolean(reg!(a)) {
                            jump!(offset);
                        }
                    }
                    op::JumpIfNullish => {
                        let offset = ext!() as i32;
                        if reg!(a).is_nullish() {
                            jump!(offset);
                        }
                    }
                    op::JumpIfNotNullish => {
                        let offset = ext!() as i32;
                        if !reg!(a).is_nullish() {
                            jump!(offset);
                        }
                    }
                    op::JumpIfUndef => {
                        let offset = ext!() as i32;
                        if reg!(a).is_undefined() {
                            jump!(offset);
                        }
                    }
                    op::JumpIfNotUndef => {
                        let offset = ext!() as i32;
                        if !reg!(a).is_undefined() {
                            jump!(offset);
                        }
                    }
                    op::JumpIfInt => {
                        let offset = ext!() as i32;
                        if reg!(a).as_int() == Some(b as i32) {
                            jump!(offset);
                        }
                    }

                    op::Call | op::New | op::CallSpread | op::NewSpread => {
                        let abs = base + a;
                        let opcode = ins_op(ins);
                        self.agent.frames[fi].pc = pc as u32;
                        self.agent.budget -= 1;
                        if self.agent.budget <= 0 || self.agent.heap.gc_pending {
                            tri!(self.safepoint());
                        }
                        let argc = if opcode == op::CallSpread || opcode == op::NewSpread {
                            tri!(self.spread_arguments(abs))
                        } else {
                            b
                        };
                        let new_target = if opcode == op::New || opcode == op::NewSpread {
                            Some(self.agent.regs[abs])
                        } else {
                            None
                        };
                        if tri!(self.invoke_at(abs, argc, new_target)) {
                            continue 'frame;
                        }
                        self.agent.top = base + nregs;
                    }
                    op::CallEval => {
                        let abs = base + a;
                        self.agent.frames[fi].pc = pc as u32;
                        self.agent.budget -= 1;
                        if self.agent.budget <= 0 || self.agent.heap.gc_pending {
                            tri!(self.safepoint());
                        }
                        let callee = self.agent.regs[abs];
                        let is_eval = self
                            .intrinsic_if_created(Intrinsic::Eval)
                            .is_some_and(|e| callee == Value::object(e));
                        if !is_eval {
                            let argc = if b == 255 {
                                tri!(self.spread_arguments(abs))
                            } else {
                                b
                            };
                            if tri!(self.invoke_at(abs, argc, None)) {
                                continue 'frame;
                            }
                            self.agent.top = base + nregs;
                        } else {
                            let argument = if b == 255 {
                                match self.agent.regs[abs + 2].as_object() {
                                    Some(list) => {
                                        let heap = &self.agent.heap;
                                        heap.dense(heap.idx(list))
                                            .first()
                                            .copied()
                                            .unwrap_or(Value::UNDEFINED)
                                    }
                                    None => Value::UNDEFINED,
                                }
                            } else if b > 0 {
                                self.agent.regs[abs + 2]
                            } else {
                                Value::UNDEFINED
                            };
                            match argument.as_string() {
                                None => self.agent.regs[abs] = argument,
                                Some(source) => {
                                    let caller = EvalCaller {
                                        strict: is_strict!(),
                                        in_function: f.flags.has(CodeFlags::IN_FUNCTION),
                                        in_method: f.flags.has(CodeFlags::HAS_HOME_OBJECT),
                                        in_derived_constructor: f
                                            .flags
                                            .has(CodeFlags::DERIVED_CONSTRUCTOR),
                                        in_class_field_initializer: f
                                            .flags
                                            .has(CodeFlags::FIELD_INIT),
                                        env,
                                        this: reg!(c),
                                        new_target: reg!(c + 1),
                                        callee: reg!(c + 2),
                                    };
                                    tri!(self.push_eval_frame(abs, source, &caller));
                                    continue 'frame;
                                }
                            }
                        }
                    }
                    op::Return | op::ReturnUndef => {
                        let mut value = if ins_op(ins) == op::Return {
                            reg!(a)
                        } else {
                            Value::UNDEFINED
                        };
                        if frame.flags & FRAME_CONSTRUCT != 0 && !value.is_object() {
                            if frame.flags & FRAME_DERIVED != 0 {
                                let caller_realm = if frame.flags & FRAME_ENTRY != 0 {
                                    entry_realm
                                } else if fi > 0 {
                                    self.agent.frames[fi - 1].realm
                                } else {
                                    frame.realm
                                };
                                match self.derived_return_value(fi, base, value, caller_realm) {
                                    Ok(v) => value = v,
                                    Err(err) => {
                                        self.agent.frames.pop();
                                        if frame.flags & FRAME_ENTRY != 0 {
                                            return Err(err);
                                        }
                                        if err == Thrown::Exception && self.unwind() {
                                            continue 'frame;
                                        }
                                        self.unwind_all();
                                        return Err(err);
                                    }
                                }
                            } else {
                                value = self.agent.regs[base - 1];
                            }
                        }
                        self.agent.regs[base - 2] = value;
                        self.agent.frames.pop();
                        if frame.flags & FRAME_ENTRY != 0 {
                            return Ok(value);
                        }
                        continue 'frame;
                    }
                    op::Throw => {
                        let value = reg!(a);
                        break 'run self.throw(value);
                    }

                    op::ForInPrep => reg!(a) = tri!(self.for_in_prepare(reg!(b))),
                    op::ForInNext => {
                        let offset = ext!() as i32;
                        match tri!(self.for_in_next(reg!(b))) {
                            Some(k) => reg!(a) = k,
                            None => jump!(offset),
                        }
                    }
                    op::GetIterator => {
                        let mark = self.roots_mark();
                        let result = if c != 0 {
                            self.get_async_iterator(reg!(b))
                        } else {
                            self.get_iterator(reg!(b))
                        };
                        self.reset_roots(mark);
                        reg!(a) = tri!(result);
                    }
                    op::IterNext => {
                        let offset = ext!() as i32;
                        let mark = self.roots_mark();
                        let result = self.iterator_step(reg!(b));
                        self.reset_roots(mark);
                        match tri!(result) {
                            Some(value) => reg!(a) = value,
                            None => jump!(offset),
                        }
                    }
                    op::IterClose => {
                        tri!(self.iterator_close(reg!(a), b != 0));
                    }
                    op::CreateArguments => {
                        let whole = self.agent.frames[fi];
                        reg!(a) = Value::object(self.create_arguments(&whole, f, env));
                    }
                    op::CreateRest => {
                        let values = self.list_values(self.agent.frames[fi].args);
                        let rest = values.get(b..).unwrap_or(&[]);
                        reg!(a) = Value::object(self.array_from(rest));
                    }

                    op::LoadSuperBase..=op::DefineClassField => {
                        tri!(self.exec_class_op(
                            fi,
                            &frame,
                            f,
                            keys,
                            base,
                            nregs,
                            ins,
                            &mut pc,
                            &mut env,
                        ));
                    }

                    op::GeneratorStart => {
                        self.agent.frames[fi].pc = pc as u32;
                        let generator = tri!(self.generator_start(
                            fi,
                            &frame,
                            base,
                            nregs,
                            pc as u32,
                            env,
                            (b != 0).then_some(a)
                        ));
                        self.agent.regs[base - 2] = generator;
                        self.agent.frames.pop();
                        if frame.flags & FRAME_ENTRY != 0 {
                            return Ok(generator);
                        }
                        continue 'frame;
                    }
                    op::Yield => {
                        let offset = ext!() as i32;
                        let return_pc = (pc as i64 + i64::from(offset)) as u32;
                        let result = tri!(self.generator_yield(
                            fi,
                            base,
                            nregs,
                            pc as u32,
                            env,
                            reg!(b),
                            false,
                            SuspendKind::Yield {
                                dst: a as u8,
                                return_pc,
                            },
                        ));
                        return Ok(result);
                    }
                    op::YieldRaw => {
                        let result = tri!(self.generator_yield(
                            fi,
                            base,
                            nregs,
                            pc as u32,
                            env,
                            reg!(c),
                            true,
                            SuspendKind::YieldRaw {
                                val_reg: a as u8,
                                kind_reg: b as u8,
                            },
                        ));
                        return Ok(result);
                    }
                    op::YieldStarStep => {
                        self.agent.frames[fi].pc = pc as u32;
                        let (out_val, out_kind) =
                            tri!(self.yield_star_step(reg!(a), reg!(b), reg!(c)));
                        self.agent.top = base + nregs;
                        reg!(a) = out_val;
                        reg!(c) = Value::int(out_kind);
                    }

                    op::AsyncStart => {
                        reg!(a) = tri!(self.async_start(fi, &frame, env));
                    }
                    op::Await => {
                        self.agent.frames[fi].pc = pc as u32;
                        let record = reg!(c);
                        tri!(self.await_value(reg!(b), record));
                        self.agent.top = base + nregs;
                        let promise = tri!(self.async_suspend(
                            fi,
                            base,
                            nregs,
                            pc as u32,
                            env,
                            record,
                            SuspendKind::Await { dst: a as u8 }
                        ));
                        self.agent.regs[base - 2] = promise;
                        self.agent.frames.pop();
                        if frame.flags & FRAME_ENTRY != 0 {
                            return Ok(promise);
                        }
                        continue 'frame;
                    }
                    op::AsyncGenYield | op::AsyncGenYieldRaw => {
                        let raw = ins_op(ins) == op::AsyncGenYieldRaw;
                        let return_pc = if raw {
                            0
                        } else {
                            let offset = ext!() as i32;
                            (pc as i64 + i64::from(offset)) as u32
                        };
                        self.agent.frames[fi].pc = pc as u32;
                        let record = reg!(c);
                        let value = if raw { reg!(a) } else { reg!(b) };
                        let next = tri!(self.async_gen_yield(record, value));
                        self.agent.top = base + nregs;
                        // The request to go on with, when one is waiting.
                        let suspend = match next {
                            Some((AGEN_NEXT, v)) => {
                                reg!(a) = v;
                                if raw {
                                    reg!(b) = Value::int(0);
                                }
                                None
                            }
                            Some((AGEN_THROW, v)) => {
                                if !raw {
                                    break 'run self.throw(v);
                                }
                                reg!(a) = v;
                                reg!(b) = Value::int(1);
                                None
                            }
                            Some((_, v)) => match self.await_value(v, record) {
                                Ok(()) if raw => Some(SuspendKind::AwaitReturnRaw {
                                    val_reg: a as u8,
                                    kind_reg: b as u8,
                                }),
                                Ok(()) => Some(SuspendKind::AwaitReturn {
                                    dst: a as u8,
                                    return_pc,
                                }),
                                Err(Thrown::Exception) if raw => {
                                    reg!(a) = self.take_exception();
                                    reg!(b) = Value::int(1);
                                    None
                                }
                                Err(e) => break 'run e,
                            },
                            None if raw => Some(SuspendKind::YieldRaw {
                                val_reg: a as u8,
                                kind_reg: b as u8,
                            }),
                            None => Some(SuspendKind::Yield {
                                dst: a as u8,
                                return_pc,
                            }),
                        };
                        if let Some(kind) = suspend {
                            self.agent.top = base + nregs;
                            tri!(self.async_suspend(fi, base, nregs, pc as u32, env, record, kind));
                            self.agent.regs[base - 2] = Value::UNDEFINED;
                            self.agent.frames.pop();
                            if frame.flags & FRAME_ENTRY != 0 {
                                return Ok(Value::UNDEFINED);
                            }
                            continue 'frame;
                        }
                    }
                    op::AsyncGenReturn => {
                        self.agent.frames[fi].pc = pc as u32;
                        tri!(self.async_gen_complete(reg!(b), reg!(a), c != 0));
                        self.agent.regs[base - 2] = Value::UNDEFINED;
                        self.agent.frames.pop();
                        if frame.flags & FRAME_ENTRY != 0 {
                            return Ok(Value::UNDEFINED);
                        }
                        continue 'frame;
                    }
                    op::AsyncYieldStar => {
                        self.agent.frames[fi].pc = pc as u32;
                        let mark = self.roots_mark();
                        let result = self.async_yield_star(reg!(a), reg!(b), reg!(c));
                        self.reset_roots(mark);
                        let (value, state) = tri!(result);
                        self.agent.top = base + nregs;
                        reg!(a) = value;
                        reg!(c) = Value::int(state);
                    }
                    op::AsyncIterCall => {
                        self.agent.frames[fi].pc = pc as u32;
                        let mark = self.roots_mark();
                        let result = self.async_iter_call(reg!(b));
                        self.reset_roots(mark);
                        reg!(a) = tri!(result);
                        self.agent.top = base + nregs;
                    }
                    op::IterResult => {
                        let offset = ext!() as i32;
                        self.agent.frames[fi].pc = pc as u32;
                        let mark = self.roots_mark();
                        let result = self.iter_result_value(reg!(a), reg!(b));
                        self.reset_roots(mark);
                        self.agent.top = base + nregs;
                        match tri!(result) {
                            Some(value) => reg!(a) = value,
                            None => jump!(offset),
                        }
                    }
                    op::AsyncIterClose => {
                        let offset = ext!() as i32;
                        self.agent.frames[fi].pc = pc as u32;
                        let mark = self.roots_mark();
                        let result = self.async_iter_close(reg!(b), c != 0);
                        self.reset_roots(mark);
                        self.agent.top = base + nregs;
                        match tri!(result) {
                            Some(value) => reg!(a) = value,
                            None => jump!(offset),
                        }
                    }
                    op::ModuleInit => {
                        self.agent.frames[fi].pc = pc as u32;
                        let record = reg!(a);
                        self.agent.module_record = record;
                        self.agent.top = base + nregs;
                        let promise = tri!(self.async_suspend(
                            fi,
                            base,
                            nregs,
                            pc as u32,
                            env,
                            record,
                            SuspendKind::Await { dst: (a + 1) as u8 }
                        ));
                        self.agent.regs[base - 2] = promise;
                        self.agent.frames.pop();
                        if frame.flags & FRAME_ENTRY != 0 {
                            return Ok(promise);
                        }
                        continue 'frame;
                    }
                    op::ImportDeref => {
                        let name = key!(ext!());
                        let value = reg!(a);
                        if value.is_object() {
                            reg!(a) = tri!(self.import_deref(value, name));
                        }
                    }
                    op::ImportMeta => {
                        reg!(a) = tri!(self.import_meta(frame.script));
                    }
                    op::ImportCall => {
                        self.agent.frames[fi].pc = pc as u32;
                        let mark = self.roots_mark();
                        let result = self.import_call(reg!(b), reg!(c));
                        self.reset_roots(mark);
                        self.agent.top = base + nregs;
                        reg!(a) = tri!(result);
                    }
                    op::NewDisposeStack => {
                        reg!(a) = self.new_dispose_capability();
                    }
                    op::AddDisposable => {
                        self.agent.frames[fi].pc = pc as u32;
                        let mark = self.roots_mark();
                        let result = self.add_disposable_resource(reg!(a), reg!(b), c as i32);
                        self.reset_roots(mark);
                        self.agent.top = base + nregs;
                        tri!(result);
                    }
                    op::DisposeSync | op::DisposeStep => {
                        self.agent.frames[fi].pc = pc as u32;
                        let (cap, k) = if ins_op(ins) == op::DisposeSync {
                            (reg!(a), b)
                        } else {
                            (reg!(b), c)
                        };
                        let mut kind = reg!(k).as_int().unwrap_or(0);
                        let mut value = reg!(k + 1);
                        let mark = self.roots_mark();
                        let result = if ins_op(ins) == op::DisposeSync {
                            self.dispose_all_sync(cap, &mut kind, &mut value)
                                .map(|()| crate::builtins::DisposeStep::Done)
                        } else {
                            self.dispose_step(cap, &mut kind, &mut value)
                        };
                        self.reset_roots(mark);
                        self.agent.top = base + nregs;
                        reg!(k) = Value::int(kind);
                        reg!(k + 1) = value;
                        if ins_op(ins) == op::DisposeStep {
                            match tri!(result) {
                                crate::builtins::DisposeStep::Done => {
                                    reg!(a + 1) = Value::int(0);
                                }
                                crate::builtins::DisposeStep::Await(v) => {
                                    reg!(a) = v;
                                    reg!(a + 1) = Value::int(1);
                                }
                            }
                        } else {
                            tri!(result);
                        }
                    }
                    op::DisposeMerge => {
                        let mut kind = reg!(b).as_int().unwrap_or(0);
                        let mut value = reg!(b + 1);
                        let error = reg!(a);
                        let mark = self.roots_mark();
                        self.dispose_merge(&mut kind, &mut value, error);
                        self.reset_roots(mark);
                        reg!(b) = Value::int(kind);
                        reg!(b + 1) = value;
                    }
                    op::RequireObject => {
                        if !reg!(a).is_object() {
                            break 'run self.type_error(
                                "Result of the iterator's return method is not an object",
                            );
                        }
                    }
                    op::AsyncReturn => {
                        self.agent.frames[fi].pc = pc as u32;
                        let promise = tri!(self.async_settle(reg!(b), reg!(a), c != 0));
                        self.agent.regs[base - 2] = promise;
                        self.agent.frames.pop();
                        if frame.flags & FRAME_ENTRY != 0 {
                            return Ok(promise);
                        }
                        continue 'frame;
                    }

                    op::Unsupported => {
                        let name = script.name(ext!());
                        let feature = String::from_utf8_lossy(name).into_owned();
                        break 'run self.unsupported(&feature);
                    }
                    _ => break 'run self.internal("unknown instruction"),
                }
            };

            self.agent.frames[fi].pc = pc as u32;
            // An exception raised while the heap refuses to grow, or after
            // a stale reference was seen, is not one script may catch.
            let thrown = match self.agent.heap.poison() {
                Some(why) if thrown == Thrown::Exception => self.poisoned(why),
                _ => thrown,
            };
            match thrown {
                Thrown::Exception => {
                    if !self.unwind() {
                        return Err(Thrown::Exception);
                    }
                }
                Thrown::Terminate => {
                    self.unwind_all();
                    return Err(Thrown::Terminate);
                }
            }
        }
    }

    // ----- property access for the loop -----

    /// `base.key` for a name that is not an array index.
    #[inline(never)]
    fn get_field(&mut self, base: Value, key: Key) -> JsResult<Value> {
        if let Some(o) = base.as_object() {
            let heap = &self.agent.heap;
            let mut i = heap.idx(o);
            let is_length = key == self.agent.names.length;
            loop {
                let rec = &heap.objects[i];
                if rec.has(F_LAZY)
                    || rec.kind() == Kind::Proxy
                    || rec.kind() == Kind::TypedArray
                    || (is_length && rec.kind() == Kind::Array)
                {
                    break;
                }
                match heap.lookup(i, key) {
                    Some((slot, attrs)) => {
                        let value = heap.slots.get(rec.slots, slot as usize);
                        if attrs & ATTR_ACCESSOR == 0 && !value.is_internal() {
                            return Ok(value);
                        }
                        break;
                    }
                    None => match heap.prototype(i).as_object() {
                        Some(proto) => i = heap.idx(proto),
                        None => return Ok(Value::UNDEFINED),
                    },
                }
            }
        }
        self.get_v(base, PropKey::Key(key))
    }

    /// `base.key = value`.
    #[inline(never)]
    fn put_field(&mut self, base: Value, key: Key, value: Value, strict: bool) -> JsResult<()> {
        if let Some(o) = base.as_object() {
            let heap = &mut self.agent.heap;
            let i = heap.idx(o);
            let rec = heap.objects[i];
            if !rec.has(F_LAZY)
                && rec.kind() != Kind::Proxy
                && let Some((slot, attrs)) = heap.lookup(i, key)
                && attrs & (ATTR_ACCESSOR | ATTR_WRITABLE) == ATTR_WRITABLE
                && !heap.slots.get(rec.slots, slot as usize).is_internal()
            {
                heap.slots.set(rec.slots, slot as usize, value);
                return Ok(());
            }
        }
        self.put_v(base, PropKey::Key(key), value, strict)
    }

    /// `base[key]`.
    #[inline(never)]
    fn get_index(&mut self, base: Value, key: Value) -> JsResult<Value> {
        if let (Some(o), Some(index)) = (base.as_object(), key.as_int())
            && index >= 0
        {
            let heap = &self.agent.heap;
            let i = heap.idx(o);
            let value = heap.dense_get(i, index as u32);
            if !value.is_hole() && !value.is_internal() {
                return Ok(value);
            }
            if heap.objects[i].kind() == Kind::TypedArray {
                // 10.4.5.4 [[Get]]: an integer index never reaches the
                // prototype.
                return Ok(self.ta_get_index(o, index as usize));
            }
        }
        if base.is_nullish() {
            let what = self.display(base);
            return Err(self.type_error(&format!("Cannot read properties of {what}")));
        }
        let k = self.to_property_key(key)?;
        self.get_v(base, k)
    }

    /// `base[key] = value`.
    #[inline(never)]
    fn put_index(&mut self, base: Value, key: Value, value: Value, strict: bool) -> JsResult<()> {
        if let (Some(o), Some(index)) = (base.as_object(), key.as_int())
            && index >= 0
        {
            let heap = &mut self.agent.heap;
            let i = heap.idx(o);
            let old = heap.dense_get(i, index as u32);
            if !old.is_hole() && !old.is_internal() {
                heap.dense_set(i, index as u32, value);
                return Ok(());
            }
            if heap.objects[i].kind() == Kind::TypedArray
                && let Some(v) = self.ta_parts(o)
            {
                // 10.4.5.5 [[Set]] with the typed array as receiver: a
                // Number (or a BigInt for a BigInt array) needs no
                // conversion that could run script.
                let n = if v.ty.is_bigint() {
                    value
                        .as_bigint()
                        .map(|b| super::typed::Numeric::Big(self.agent.heap.bigint(b).to_u64()))
                } else {
                    value.as_number().map(super::typed::Numeric::Num)
                };
                if let Some(n) = n {
                    self.ta_store(o, index as usize, n);
                    return Ok(());
                }
            }
        }
        if base.is_nullish() {
            let what = self.display(base);
            return Err(self.type_error(&format!("Cannot set properties of {what}")));
        }
        let k = self.to_property_key(key)?;
        self.put_v(base, k, value, strict)
    }

    /// `delete base[key]`.
    #[inline(never)]
    fn delete_value(&mut self, base: Value, key: PropKey, strict: bool) -> JsResult<Value> {
        let object = self.to_object(base)?;
        let deleted = self.delete(object, key)?;
        if !deleted && strict {
            let name = self.key_display(key);
            return Err(self.type_error(&format!("Cannot delete property '{name}'")));
        }
        Ok(Value::boolean(deleted))
    }

    fn clone_env(&mut self, env: ObjRef) -> ObjRef {
        let heap = &mut self.agent.heap;
        let rec = heap.objects[heap.idx(env)];
        let count = heap.shapes.slot_count(rec.shape) as usize;
        let copy = heap.alloc_object(Kind::Env, rec.shape, count);
        for slot in 0..count {
            let value = heap.slot(env, slot);
            heap.set_slot(copy, slot, value);
        }
        if rec.has(F_K1) {
            heap.rec_mut(copy).set_flag(F_K1);
        }
        copy
    }

    /// 10.2.9 SetFunctionName for a function defined under a computed key.
    fn set_function_name(&mut self, function: Value, key: Value, prefix: usize) {
        let Some(f) = function.as_object() else {
            return;
        };
        if self.agent.heap.kind(f) != Kind::Closure {
            return;
        }
        self.materialize(f);
        let mut units: Vec<u16> = match prefix {
            1 => "get ".encode_utf16().collect(),
            2 => "set ".encode_utf16().collect(),
            _ => Vec::new(),
        };
        if let Some(symbol) = key.as_symbol() {
            let description = self.agent.heap.symbol_description(symbol);
            if let Some(d) = description.as_string() {
                units.push(u16::from(b'['));
                units.extend(self.agent.heap.str_units(d));
                units.push(u16::from(b']'));
            }
        } else if let Some(s) = key.as_string() {
            units.extend(self.agent.heap.str_units(s));
        } else if let Some(n) = key.as_number() {
            units.extend(crate::number_to_string(n).encode_utf16());
        }
        let name = self.string_from_units(&units);
        let name_key = PropKey::Key(self.agent.names.name);
        self.define_direct(f, name_key, name, ATTR_CONFIGURABLE);
    }

    /// 7.3.26 CopyDataProperties without exclusions (object spread).
    fn copy_data_properties(
        &mut self,
        target: Value,
        source: Value,
        excluded: Value,
    ) -> JsResult<()> {
        let Some(target) = target.as_object() else {
            return Ok(());
        };
        if source.is_nullish() {
            return Ok(());
        }
        let mut skip = Vec::new();
        if let Some(list) = excluded.as_object() {
            let heap = &self.agent.heap;
            let keys = heap.dense(heap.idx(list)).to_vec();
            for key in keys {
                // Strings and symbols: nothing runs. The key is kept
                // alive while getters of the source run.
                let key = self.to_property_key(key)?;
                let value = self.key_value(key);
                self.root(value);
                skip.push(key);
            }
        }
        let from = self.to_object(source)?;
        self.root(Value::object(from));
        for key in self.own_keys(from)? {
            if skip.contains(&key) {
                continue;
            }
            if let Some(prop) = self.get_own_property(from, key)?
                && prop.enumerable()
            {
                let value = self.get(from, key, Value::object(from))?;
                self.create_data_property(target, key, value)?;
            }
        }
        Ok(())
    }

    /// 13.2.8.4 GetTemplateObject: the frozen array of cooked strings with
    /// its frozen `raw` array, made once for each tagged template.
    #[inline(never)]
    fn template_object(&mut self, script: u32, func: u32, site: u32) -> JsResult<Value> {
        let Some(Some(linked)) = self.agent.scripts.get(script as usize) else {
            return Err(self.internal("template of an unlinked script"));
        };
        if let Some(&made) = linked.templates.get(&(func, site)) {
            return Ok(made);
        }
        let (code, keys) = (Arc::clone(&linked.code), Arc::clone(&linked.keys));
        let Some(strings) = code
            .function(func)
            .and_then(|f| f.templates.get(site as usize))
        else {
            return Err(self.internal("template site out of range"));
        };
        let value_of = |cx: &Cx<'_>, name: u32| match keys.get(name as usize) {
            Some(&key) => cx.agent.heap.key_value(key),
            None => Value::UNDEFINED,
        };
        let cooked: Vec<Value> = strings.cooked.iter().map(|&n| value_of(self, n)).collect();
        let raw: Vec<Value> = strings.raw.iter().map(|&n| value_of(self, n)).collect();
        let mark = self.roots_mark();
        let template = self.array_from(&cooked);
        self.root(Value::object(template));
        let raw = self.array_from(&raw);
        self.root(Value::object(raw));
        let raw_key = self.key("raw");
        self.define_direct(template, raw_key, Value::object(raw), 0);
        // Frozen: no element may change, the length neither, and nothing
        // may be added.
        for object in [raw, template] {
            if !crate::builtins::freeze(self, object)? {
                return Err(self.internal("a template object did not freeze"));
            }
        }
        self.reset_roots(mark);
        let made = Value::object(template);
        if let Some(Some(linked)) = self.agent.scripts.get_mut(script as usize) {
            linked.templates.insert((func, site), made);
        }
        Ok(made)
    }

    // ----- arguments -----

    /// The elements of the array at `regs[abs + 2]` become the arguments
    /// of the call at `abs`.
    #[inline(never)]
    fn spread_arguments(&mut self, abs: usize) -> JsResult<usize> {
        let values = match self.agent.regs[abs + 2].as_object() {
            Some(list) => {
                let heap = &self.agent.heap;
                heap.dense(heap.idx(list)).to_vec()
            }
            None => Vec::new(),
        };
        let count = values.len();
        if !self.agent.ensure_regs(abs + 2 + count + HEADROOM) {
            return Err(self.stack_overflow());
        }
        self.agent.regs[abs + 2..abs + 2 + count].copy_from_slice(&values);
        self.agent.top = self.agent.top.max(abs + 2 + count);
        Ok(count)
    }

    /// 10.4.4.6 / 10.4.4.7: the arguments object of the running function.
    #[inline(never)]
    fn create_arguments(&mut self, frame: &Frame, f: &FunctionCode, env: Value) -> ObjRef {
        let values = self.list_values(frame.args);
        let proto = self.intrinsic_in(frame.realm, Intrinsic::ObjectPrototype);
        let mapped = f.flags.has(CodeFlags::MAPPED_ARGUMENTS);
        let object = self.new_object_of(Kind::Arguments, Value::object(proto), 1);
        let mut elements = values.clone();
        if mapped {
            self.agent.heap.set_slot(object, 0, env);
            for (index, element) in elements.iter_mut().enumerate() {
                if let Some(&slot) = f.mapped.get(index)
                    && slot != u32::MAX
                {
                    *element = Value::mapped(slot);
                }
            }
        }
        let heap = &mut self.agent.heap;
        let i = heap.idx(object);
        if !elements.is_empty() && heap.dense_set_len(i, elements.len() as u32) {
            heap.dense_mut(i).copy_from_slice(&elements);
        }
        let names = &self.agent.names;
        let (length_key, callee_key) = (PropKey::Key(names.length), PropKey::Key(names.callee));
        self.define_direct(
            object,
            length_key,
            Value::from_usize(values.len()),
            ATTR_HIDDEN,
        );
        let saved = self.agent.realm;
        self.agent.realm = frame.realm;
        let iterator = self.intrinsic(Intrinsic::ArrayProtoValues);
        self.define_direct(
            object,
            WellKnown::Iterator.key(),
            Value::object(iterator),
            ATTR_HIDDEN,
        );
        if mapped {
            self.define_direct(object, callee_key, frame.callee, ATTR_HIDDEN);
        } else {
            let thrower = Value::object(self.throw_type_error_function());
            self.define_accessor_direct(object, callee_key, thrower, thrower, 0);
        }
        self.agent.realm = saved;
        object
    }

    // ----- for-in -----

    /// 14.7.5.6 ForIn/OfHeadEvaluation for `enumerate`: the state of a
    /// `for-in` loop over `value`. Slots: the object whose keys are being
    /// visited, its key list, the position in it, the visited-keys table.
    fn for_in_prepare(&mut self, value: Value) -> JsResult<Value> {
        let state = self.new_object_of(Kind::ForIn, Value::NULL, 4);
        if !value.is_nullish() {
            let object = Value::object(self.to_object(value)?);
            let visited = Value::object(self.new_object_with_proto(Value::NULL));
            let heap = &mut self.agent.heap;
            heap.set_slot(state, 0, object);
            heap.set_slot(state, 3, visited);
        } else {
            self.agent.heap.set_slot(state, 0, Value::NULL);
        }
        Ok(Value::object(state))
    }

    /// The next key of a `for-in` loop (14.7.5.9
    /// EnumerateObjectProperties): own keys before inherited ones, each
    /// name once, keys deleted before their turn skipped.
    #[inline(never)]
    fn for_in_next(&mut self, state: Value) -> JsResult<Option<Value>> {
        let Some(state) = state.as_object() else {
            return Ok(None);
        };
        loop {
            let current = self.agent.heap.slot(state, 0);
            let Some(object) = current.as_object() else {
                return Ok(None);
            };
            let mut list = self.agent.heap.slot(state, 1);
            if list.is_undefined() {
                let mark = self.roots_mark();
                let keys = self.own_keys(object)?;
                let mut values = Vec::with_capacity(keys.len());
                for key in keys {
                    match key {
                        PropKey::Key(k) if k.is_symbol() => {}
                        _ => values.push(self.key_string(key)),
                    }
                }
                list = Value::object(self.new_list(&values));
                self.reset_roots(mark);
                let heap = &mut self.agent.heap;
                heap.set_slot(state, 1, list);
                heap.set_slot(state, 2, Value::int(0));
            }
            let Some(list_object) = list.as_object() else {
                return Ok(None);
            };
            let position = self
                .agent
                .heap
                .slot(state, 2)
                .as_number()
                .unwrap_or(0.0) as u32;
            let li = self.agent.heap.idx(list_object);
            if position >= self.agent.heap.dense_len(li) {
                let proto = self.get_prototype_of(object)?;
                let heap = &mut self.agent.heap;
                heap.set_slot(state, 0, proto);
                heap.set_slot(state, 1, Value::UNDEFINED);
                self.tick()?;
                continue;
            }
            let name = self.agent.heap.dense_get(li, position);
            self.agent
                .heap
                .set_slot(state, 2, Value::from_u32(position + 1));
            let key = self.to_property_key(name)?;
            let Some(prop) = self.get_own_property(object, key)? else {
                continue;
            };
            let visited = self.agent.heap.slot(state, 3);
            let already = match visited.as_object() {
                Some(v) => self.get_own_property_ordinary(v, key).is_some(),
                None => false,
            };
            if already {
                continue;
            }
            if let Some(v) = visited.as_object() {
                self.define_direct(v, key, Value::TRUE, crate::heap::shape::ATTR_DEFAULT);
            }
            if prop.enumerable() {
                return Ok(Some(name));
            }
        }
    }

    // ----- iteration -----

    /// 7.4.3 GetIterator (sync): an iterator record for `value`. Slots:
    /// the iterator, its `next` method, whether it is done.
    pub(crate) fn get_iterator(&mut self, value: Value) -> JsResult<Value> {
        let method = self.get_method(value, WellKnown::Iterator.key())?;
        if method.is_undefined() {
            let what = self.display(value);
            return Err(self.type_error(&format!("{what} is not iterable")));
        }
        self.get_iterator_from_method(value, method)
    }

    /// 7.4.2 GetIteratorFromMethod: an iterator record for `value` from
    /// its `@@iterator` method, which the caller has read already.
    pub(crate) fn get_iterator_from_method(
        &mut self,
        value: Value,
        method: Value,
    ) -> JsResult<Value> {
        let iterator = self.call(method, value, &[])?;
        let Some(object) = iterator.as_object() else {
            return Err(self.type_error("Result of the Symbol.iterator method is not an object"));
        };
        self.root(iterator);
        let next_key = PropKey::Key(self.agent.names.next);
        let next = self.get(object, next_key, iterator)?;
        let record = self.new_object_of(Kind::IteratorRecord, Value::NULL, 3);
        let heap = &mut self.agent.heap;
        heap.set_slot(record, 0, iterator);
        heap.set_slot(record, 1, next);
        heap.set_slot(record, 2, Value::FALSE);
        Ok(Value::object(record))
    }

    /// 7.4.8 IteratorStepValue: the next value, or `None` when done.
    pub(crate) fn iterator_step(&mut self, record: Value) -> JsResult<Option<Value>> {
        let Some(record) = record.as_object() else {
            return Ok(None);
        };
        let heap = &self.agent.heap;
        if heap.slot(record, 2) == Value::TRUE {
            return Ok(None);
        }
        let (iterator, next) = (heap.slot(record, 0), heap.slot(record, 1));
        let result = self.iterator_step_inner(iterator, next);
        if !matches!(result, Ok(Some(_))) {
            self.agent.heap.set_slot(record, 2, Value::TRUE);
        }
        result
    }

    fn iterator_step_inner(&mut self, iterator: Value, next: Value) -> JsResult<Option<Value>> {
        if let Some(o) = iterator.as_object()
            && self.agent.heap.kind(o) == Kind::ArrayIterator
            && next == Value::object(self.intrinsic(Intrinsic::ArrayIteratorNext))
        {
            return crate::builtins::array::array_iterator_step(self, o);
        }
        let result = self.call(next, iterator, &[])?;
        let Some(object) = result.as_object() else {
            return Err(self.type_error("Iterator result is not an object"));
        };
        self.root(result);
        let done_key = PropKey::Key(self.agent.names.done);
        let done = self.get(object, done_key, result)?;
        if self.to_boolean(done) {
            return Ok(None);
        }
        let value_key = PropKey::Key(self.agent.names.value);
        Ok(Some(self.get(object, value_key, result)?))
    }

    /// 7.4.3 GetIterator ( obj, async ): an async iterator record for
    /// `value`; a sync iterable is wrapped by CreateAsyncFromSyncIterator.
    pub(crate) fn get_async_iterator(&mut self, value: Value) -> JsResult<Value> {
        let method = self.get_method(value, WellKnown::AsyncIterator.key())?;
        if !method.is_undefined() {
            let iterator = self.call(method, value, &[])?;
            let Some(object) = iterator.as_object() else {
                return Err(
                    self.type_error("Result of the Symbol.asyncIterator method is not an object")
                );
            };
            self.root(iterator);
            let next_key = PropKey::Key(self.agent.names.next);
            let next = self.get(object, next_key, iterator)?;
            let record = self.new_object_of(Kind::IteratorRecord, Value::NULL, 3);
            let heap = &mut self.agent.heap;
            heap.set_slot(record, 0, iterator);
            heap.set_slot(record, 1, next);
            heap.set_slot(record, 2, Value::FALSE);
            return Ok(Value::object(record));
        }
        let sync = self.get_method(value, WellKnown::Iterator.key())?;
        if sync.is_undefined() {
            let what = self.display(value);
            return Err(self.type_error(&format!("{what} is not async iterable")));
        }
        let record = self.get_iterator_from_method(value, sync)?;
        self.root(record);
        self.create_async_from_sync_iterator(record)
    }

    /// `op::AsyncIterCall`: `Call(record.[[NextMethod]], record.[[Iterator]])`
    /// of a `for await` step, whose result is awaited next.
    fn async_iter_call(&mut self, record: Value) -> JsResult<Value> {
        let Some(r) = record.as_object() else {
            return Err(self.internal("iterator record expected"));
        };
        self.root(record);
        let (iterator, next) = (self.agent.heap.slot(r, 0), self.agent.heap.slot(r, 1));
        let result = self.call(next, iterator, &[]);
        if result.is_err() {
            self.agent.heap.set_slot(r, 2, Value::TRUE);
        }
        result
    }

    /// `op::IterResult`: the rest of IteratorStepValue on an awaited
    /// result. `None` when it is done.
    fn iter_result_value(&mut self, result: Value, record: Value) -> JsResult<Option<Value>> {
        let Some(r) = record.as_object() else {
            return Err(self.internal("iterator record expected"));
        };
        self.root(record);
        self.root(result);
        let step = self.iter_result_inner(result);
        if !matches!(step, Ok(Some(_))) {
            self.agent.heap.set_slot(r, 2, Value::TRUE);
        }
        step
    }

    fn iter_result_inner(&mut self, result: Value) -> JsResult<Option<Value>> {
        let Some(object) = result.as_object() else {
            return Err(self.type_error("Iterator result is not an object"));
        };
        let done_key = PropKey::Key(self.agent.names.done);
        let done = self.get(object, done_key, result)?;
        if self.to_boolean(done) {
            return Ok(None);
        }
        let value_key = PropKey::Key(self.agent.names.value);
        Ok(Some(self.get(object, value_key, result)?))
    }

    /// `op::AsyncIterClose`: 7.4.13 AsyncIteratorClose up to the await.
    /// `Some(result)` of `return()` to await, `None` when there is
    /// nothing to await (no `return` method, or with `throwing` an error
    /// that is ignored).
    fn async_iter_close(&mut self, record: Value, throwing: bool) -> JsResult<Option<Value>> {
        let Some(r) = record.as_object() else {
            return Ok(None);
        };
        if self.agent.heap.slot(r, 2) == Value::TRUE {
            return Ok(None);
        }
        self.agent.heap.set_slot(r, 2, Value::TRUE);
        self.root(record);
        let iterator = self.agent.heap.slot(r, 0);
        let return_key = PropKey::Key(self.agent.names.return_);
        let result = match self.get_method(iterator, return_key) {
            Ok(method) if method.is_undefined() => return Ok(None),
            Ok(method) => self.call(method, iterator, &[]),
            Err(error) => Err(error),
        };
        match result {
            Ok(value) => Ok(Some(value)),
            Err(Thrown::Exception) if throwing => {
                self.take_exception();
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    /// `op::AsyncYieldStar`: the steps of `yield*` in an async generator
    /// (15.5.5 step 7) between its awaits and yields.
    fn async_yield_star(
        &mut self,
        received: Value,
        record_val: Value,
        state: Value,
    ) -> JsResult<(Value, i32)> {
        let Some(record) = record_val.as_object() else {
            return Err(self.internal("yield* missing iterator record"));
        };
        self.root(record_val);
        self.root(received);
        let iterator = self.agent.heap.slot(record, 0);
        self.root(iterator);
        match state.as_int().unwrap_or(0) {
            0 => {
                let next = self.agent.heap.slot(record, 1);
                Ok((self.call(next, iterator, &[received])?, 10))
            }
            1 => {
                let throw_key = PropKey::Key(self.agent.names.throw_);
                let throw_method = self.get_method(iterator, throw_key)?;
                if !throw_method.is_undefined() {
                    return Ok((self.call(throw_method, iterator, &[received])?, 10));
                }
                // AsyncIteratorClose(iteratorRecord, normal), then a TypeError.
                let return_key = PropKey::Key(self.agent.names.return_);
                let return_method = self.get_method(iterator, return_key)?;
                if return_method.is_undefined() {
                    return Err(self.type_error("The iterator does not provide a 'throw' method"));
                }
                Ok((self.call(return_method, iterator, &[])?, 13))
            }
            2 => {
                let return_key = PropKey::Key(self.agent.names.return_);
                let return_method = self.get_method(iterator, return_key)?;
                if return_method.is_undefined() {
                    return Ok((received, 12));
                }
                Ok((self.call(return_method, iterator, &[received])?, 11))
            }
            state @ (10 | 11) => {
                let Some(object) = received.as_object() else {
                    return Err(self.type_error("Iterator result is not an object"));
                };
                let done_key = PropKey::Key(self.agent.names.done);
                let done = self.get(object, done_key, received)?;
                let done = self.to_boolean(done);
                let value_key = PropKey::Key(self.agent.names.value);
                let value = self.get(object, value_key, received)?;
                Ok((value, if !done { 0 } else if state == 10 { 1 } else { 2 }))
            }
            12 => Ok((received, 2)),
            _ => {
                if !received.is_object() {
                    return Err(
                        self.type_error("Result of the iterator's return method is not an object")
                    );
                }
                Err(self.type_error("The iterator does not provide a 'throw' method"))
            }
        }
    }

    /// 7.4.11 IteratorClose. With `throwing`, an exception is already on
    /// its way and whatever `return` does is ignored.
    pub(crate) fn iterator_close(&mut self, record: Value, throwing: bool) -> JsResult<()> {
        let Some(record) = record.as_object() else {
            return Ok(());
        };
        let heap = &mut self.agent.heap;
        if heap.slot(record, 2) == Value::TRUE {
            return Ok(());
        }
        heap.set_slot(record, 2, Value::TRUE);
        let iterator = heap.slot(record, 0);
        let return_key = PropKey::Key(self.agent.names.return_);
        let result = match self.get_method(iterator, return_key) {
            Ok(method) if method.is_undefined() => return Ok(()),
            Ok(method) => self.call(method, iterator, &[]),
            Err(error) => Err(error),
        };
        match result {
            Err(Thrown::Terminate) => Err(Thrown::Terminate),
            _ if throwing => {
                self.take_exception();
                Ok(())
            }
            Err(error) => Err(error),
            Ok(value) if !value.is_object() => {
                Err(self.type_error("Result of the iterator's return method is not an object"))
            }
            Ok(_) => Ok(()),
        }
    }

    /// Appends everything `iterable` yields to `array`.
    fn array_spread(&mut self, array: Value, iterable: Value) -> JsResult<()> {
        let Some(array) = array.as_object() else {
            return Ok(());
        };
        let record = self.get_iterator(iterable)?;
        self.root(record);
        loop {
            let mark = self.roots_mark();
            let step = self.iterator_step(record);
            self.reset_roots(mark);
            let Some(value) = step? else {
                return Ok(());
            };
            let heap = &mut self.agent.heap;
            let i = heap.idx(array);
            let len = heap.array_len(i);
            if len == u32::MAX {
                return Err(self.range_error("Invalid array length"));
            }
            heap.element_store(i, len, value, crate::heap::shape::ATTR_DEFAULT);
        }
    }

    /// Calls `each` with every value `iterable` yields, closing the
    /// iterator if `each` fails. For built-ins that take iterables.
    pub fn iterate(
        &mut self,
        iterable: Value,
        each: &mut dyn FnMut(&mut Cx<'_>, Value) -> JsResult<()>,
    ) -> JsResult<()> {
        let record = self.get_iterator(iterable)?;
        self.root(record);
        loop {
            let mark = self.roots_mark();
            let step = self.iterator_step(record);
            let Some(value) = step? else {
                self.reset_roots(mark);
                return Ok(());
            };
            self.root(value);
            let result = each(self, value);
            self.reset_roots(mark);
            if let Err(error) = result {
                if error == Thrown::Exception {
                    let pending = self.take_exception();
                    self.root(pending);
                    self.iterator_close(record, true)?;
                    return Err(self.throw(pending));
                }
                return Err(error);
            }
        }
    }

    // ----- classes, super and private elements -----

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn exec_class_op(
        &mut self,
        fi: usize,
        frame: &HotFrame,
        f: &FunctionCode,
        keys: &[Key],
        base: usize,
        nregs: usize,
        ins: u32,
        pc: &mut usize,
        env: &mut Value,
    ) -> JsResult<()> {
        let a = ins_a(ins);
        let b = ins_b(ins);
        let c = ins_c(ins);
        let ext = |pc: &mut usize| -> u32 {
            let x = f.code.get(*pc).copied().unwrap_or(0);
            *pc += 1;
            x
        };
        let key_at = |x: u32| keys.get(x as usize).copied().unwrap_or(Key(0));
        let strict_now = |pc_after: usize| {
            f.flags.has(CodeFlags::STRICT)
                || (f.flags.has(CodeFlags::HAS_STRICT_RANGES) && f.is_strict_pc(pc_after as u32))
        };
        match ins_op(ins) {
            op::LoadSuperBase => {
                let v = self.get_super_base(self.agent.regs[base + b])?;
                self.agent.regs[base + a] = v;
            }
            op::GetSuperField => {
                let x = ext(pc);
                let k = key_at(f.sites.get(x as usize).copied().unwrap_or(0));
                let v = self.get_super_field(
                    self.agent.regs[base + b],
                    self.agent.regs[base + b + 1],
                    k,
                )?;
                self.agent.regs[base + a] = v;
            }
            op::SetSuperField => {
                let x = ext(pc);
                let k = key_at(f.sites.get(x as usize).copied().unwrap_or(0));
                self.set_super_field(
                    self.agent.regs[base + a],
                    self.agent.regs[base + a + 1],
                    k,
                    self.agent.regs[base + b],
                    strict_now(*pc),
                )?;
            }
            op::GetSuperIndex => {
                let v = self.get_super_index(
                    self.agent.regs[base + b],
                    self.agent.regs[base + b + 1],
                    self.agent.regs[base + c],
                )?;
                self.agent.regs[base + a] = v;
            }
            op::SetSuperIndex => {
                self.set_super_index(
                    self.agent.regs[base + a],
                    self.agent.regs[base + a + 1],
                    self.agent.regs[base + b],
                    self.agent.regs[base + c],
                    strict_now(*pc),
                )?;
            }
            op::SetHomeObject => {
                let home = self.agent.regs[base + b];
                if let Some(o) = self.agent.regs[base + a].as_object() {
                    self.agent.heap.set_slot(o, 2, home);
                }
            }
            op::CheckThisInit => {
                if self.agent.regs[base + a].is_uninit() {
                    return Err(self.uninit_this_error());
                }
            }
            op::BindDerivedThisEnv => {
                if let Some(e) = env.as_object() {
                    self.agent.heap.set_slot(e, 1, Value::UNINIT);
                    self.agent.regs[base - 1] = *env;
                    self.agent.frames[fi].flags |= FRAME_THIS_IN_ENV;
                }
            }
            op::LoadThisFromEnv => {
                self.agent.regs[base + a] = match self.agent.regs[base + b].as_object() {
                    Some(e) => self.agent.heap.slot(e, 1),
                    None => Value::UNINIT,
                };
            }
            op::GetEnvObj => {
                self.agent.regs[base + a] = self.env_hops(*env, ins_bx(ins));
            }
            op::GetProtoOf => {
                let v = match self.agent.regs[base + b].as_object() {
                    Some(o) => self.get_prototype_of(o)?,
                    None => Value::NULL,
                };
                self.agent.regs[base + a] = v;
            }
            op::SuperCall | op::SuperCallSpread => {
                self.agent.frames[fi].pc = *pc as u32;
                self.agent.budget -= 1;
                if self.agent.budget <= 0 || self.agent.heap.gc_pending {
                    self.safepoint()?;
                }
                self.super_call(fi, base, a, b, ins_op(ins) == op::SuperCallSpread)?;
                self.agent.top = base + nregs;
            }
            op::DefaultSuperCall => {
                self.agent.frames[fi].pc = *pc as u32;
                self.agent.budget -= 1;
                if self.agent.budget <= 0 || self.agent.heap.gc_pending {
                    self.safepoint()?;
                }
                self.default_super_call(fi, base)?;
                self.agent.top = base + nregs;
            }
            op::InitInstanceElements => {
                self.agent.frames[fi].pc = *pc as u32;
                let this_val = self.agent.regs[base - 1];
                let callee = self.agent.frames[fi].callee;
                self.initialize_instance_elements(this_val, callee)?;
                self.agent.top = base + nregs;
            }
            op::CreateClass => {
                let ctor_unit = ext(pc);
                self.agent.frames[fi].pc = *pc as u32;
                let has_sc = c & 1 != 0;
                let sc_val = if has_sc {
                    self.agent.regs[base + b]
                } else {
                    Value::UNDEFINED
                };
                let (cls, proto) =
                    self.create_class(frame.script, ctor_unit, *env, frame.realm, has_sc, sc_val)?;
                self.agent.top = base + nregs;
                self.agent.regs[base + a] = cls;
                self.agent.regs[base + a + 1] = proto;
            }
            op::DefineClassMethod | op::DefineClassGetter | op::DefineClassSetter => {
                self.define_class_member(
                    ins_op(ins),
                    self.agent.regs[base + a],
                    self.agent.regs[base + b],
                    self.agent.regs[base + c],
                )?;
            }
            op::SetClassName => {
                self.set_class_name(
                    self.agent.regs[base + a],
                    self.agent.regs[base + b],
                    self.agent.regs[base + c],
                );
            }
            op::NewList => {
                self.agent.regs[base + a] = Value::object(self.new_list(&[]));
            }
            op::ListPush => {
                self.list_push(self.agent.regs[base + a], self.agent.regs[base + b]);
            }
            op::SetClassElements => {
                let fields = self.agent.regs[base + b];
                let priv_methods = self.agent.regs[base + c];
                if let Some(f_obj) = self.agent.regs[base + a].as_object() {
                    let heap = &mut self.agent.heap;
                    heap.set_slot(f_obj, 3, fields);
                    heap.set_slot(f_obj, 4, priv_methods);
                }
            }
            op::RunStaticElements => {
                self.agent.frames[fi].pc = *pc as u32;
                self.run_static_elements(self.agent.regs[base + a], self.agent.regs[base + b])?;
                self.agent.top = base + nregs;
            }
            op::PushPrivateEnv => {
                let e =
                    self.push_private_env(frame.script, frame.func, ins_bx(ins), f, keys, *env)?;
                *env = Value::object(e);
                self.agent.frames[fi].env = *env;
            }
            op::InitPrivateMethod => {
                let closure = self.agent.regs[base + b];
                if let Some(pn) = self.agent.regs[base + a].as_object() {
                    let slot = if c == 2 { 3 } else { 2 };
                    self.agent.heap.set_slot(pn, slot, closure);
                }
            }
            op::GetPrivateNameDynamic => {
                let k = key_at(ext(pc));
                let v = self.resolve_private_name_dynamic(*env, k)?;
                self.agent.regs[base + a] = v;
            }
            op::GetPrivate => {
                self.agent.frames[fi].pc = *pc as u32;
                let v = self.private_get(self.agent.regs[base + b], self.agent.regs[base + c])?;
                self.agent.regs[base + a] = v;
                self.agent.top = base + nregs;
            }
            op::SetPrivate => {
                self.agent.frames[fi].pc = *pc as u32;
                self.private_set(
                    self.agent.regs[base + a],
                    self.agent.regs[base + b],
                    self.agent.regs[base + c],
                )?;
                self.agent.top = base + nregs;
            }
            op::HasPrivate => {
                let v = self.has_private(self.agent.regs[base + b], self.agent.regs[base + c])?;
                self.agent.regs[base + a] = v;
            }
            op::AddPrivateBrand => {
                self.private_method_or_accessor_add(
                    self.agent.regs[base + a],
                    self.agent.regs[base + b],
                )?;
            }
            op::DefineClassField => {
                self.agent.frames[fi].pc = *pc as u32;
                self.define_class_field(
                    self.agent.regs[base + a],
                    self.agent.regs[base + b],
                    self.agent.regs[base + c],
                )?;
                self.agent.top = base + nregs;
            }
            _ => return Err(self.internal("unknown class instruction")),
        }
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn uninit_this_error(&mut self) -> Thrown {
        self.reference_error(
            "Must call super constructor in derived class before accessing 'this' or returning from derived constructor",
        )
    }

    #[cold]
    #[inline(never)]
    fn derived_return_value(
        &mut self,
        fi: usize,
        base: usize,
        value: Value,
        caller_realm: u32,
    ) -> JsResult<Value> {
        if !value.is_undefined() {
            self.agent.realm = caller_realm;
            return Err(
                self.type_error("Derived constructors may only return object or undefined")
            );
        }
        let this_val = if self.agent.frames[fi].flags & FRAME_THIS_IN_ENV != 0 {
            match self.agent.regs[base - 1].as_object() {
                Some(e) => self.agent.heap.slot(e, 1),
                None => Value::UNINIT,
            }
        } else {
            self.agent.regs[base - 1]
        };
        if this_val.is_uninit() {
            self.agent.realm = caller_realm;
            return Err(self.uninit_this_error());
        }
        Ok(this_val)
    }

    #[inline(never)]
    fn env_hops(&self, mut env: Value, hops: usize) -> Value {
        let heap = &self.agent.heap;
        for _ in 0..hops {
            env = match env.as_object() {
                Some(o) => heap.slot(o, 0),
                None => Value::UNDEFINED,
            };
        }
        env
    }

    /// `GetSuperBase()`: prototype of `callee.[[HomeObject]]`, or `undefined`.
    #[inline(never)]
    fn get_super_base(&mut self, callee: Value) -> JsResult<Value> {
        let Some(f) = callee.as_object() else {
            return Ok(Value::UNDEFINED);
        };
        let home = self.agent.heap.slot(f, 2);
        let Some(home_obj) = home.as_object() else {
            return Ok(Value::UNDEFINED);
        };
        self.get_prototype_of(home_obj)
    }

    #[inline(never)]
    fn get_super_field(&mut self, base_val: Value, receiver: Value, k: Key) -> JsResult<Value> {
        if base_val.is_nullish() {
            let what = self.display(base_val);
            return Err(self.type_error(&format!("Cannot read properties of {what}")));
        }
        let base_obj = self.to_object(base_val)?;
        self.get(base_obj, PropKey::Key(k), receiver)
    }

    #[inline(never)]
    fn set_super_field(
        &mut self,
        base_val: Value,
        receiver: Value,
        k: Key,
        value: Value,
        strict_now: bool,
    ) -> JsResult<()> {
        if base_val.is_nullish() {
            let what = self.display(base_val);
            return Err(self.type_error(&format!("Cannot set properties of {what}")));
        }
        let base_obj = self.to_object(base_val)?;
        let pk = PropKey::Key(k);
        let ok = self.set(base_obj, pk, value, receiver)?;
        if !ok && strict_now {
            return Err(self.cannot_assign(pk));
        }
        Ok(())
    }

    #[inline(never)]
    fn get_super_index(
        &mut self,
        base_val: Value,
        receiver: Value,
        key_val: Value,
    ) -> JsResult<Value> {
        if base_val.is_nullish() {
            let what = self.display(base_val);
            return Err(self.type_error(&format!("Cannot read properties of {what}")));
        }
        let base_obj = self.to_object(base_val)?;
        let mark = self.roots_mark();
        self.root(Value::object(base_obj));
        let res = self
            .to_property_key(key_val)
            .and_then(|pk| self.get(base_obj, pk, receiver));
        self.reset_roots(mark);
        res
    }

    #[inline(never)]
    fn set_super_index(
        &mut self,
        base_val: Value,
        receiver: Value,
        key_val: Value,
        value: Value,
        strict_now: bool,
    ) -> JsResult<()> {
        if base_val.is_nullish() {
            let what = self.display(base_val);
            return Err(self.type_error(&format!("Cannot set properties of {what}")));
        }
        let base_obj = self.to_object(base_val)?;
        let mark = self.roots_mark();
        self.root(Value::object(base_obj));
        let res = self.to_property_key(key_val).and_then(|pk| {
            let ok = self.set(base_obj, pk, value, receiver)?;
            if !ok && strict_now {
                return Err(self.cannot_assign(pk));
            }
            Ok(())
        });
        self.reset_roots(mark);
        res
    }

    #[inline(never)]
    fn define_class_member(
        &mut self,
        opcode: u8,
        target: Value,
        key: Value,
        closure: Value,
    ) -> JsResult<()> {
        let Some(o) = target.as_object() else {
            return Ok(());
        };
        let k = self.to_property_key(key)?;
        let desc = match opcode {
            op::DefineClassMethod => Descriptor {
                value: Some(closure),
                writable: Some(true),
                enumerable: Some(false),
                configurable: Some(true),
                ..Descriptor::default()
            },
            op::DefineClassGetter => Descriptor {
                get: Some(closure),
                enumerable: Some(false),
                configurable: Some(true),
                ..Descriptor::default()
            },
            _ => Descriptor {
                set: Some(closure),
                enumerable: Some(false),
                configurable: Some(true),
                ..Descriptor::default()
            },
        };
        self.define_property_or_throw(o, k, &desc)
    }

    #[inline(never)]
    fn set_class_name(&mut self, cls: Value, key: Value, proto_val: Value) {
        let Some(f_obj) = cls.as_object() else {
            return;
        };
        self.set_function_name(cls, key, 0);
        if let Some(proto) = proto_val.as_object() {
            let prototype_key = PropKey::Key(self.agent.names.prototype);
            let constructor_key = PropKey::Key(self.agent.names.constructor);
            self.define_direct(f_obj, prototype_key, Value::object(proto), 0);
            self.define_direct(proto, constructor_key, Value::object(f_obj), ATTR_HIDDEN);
        }
    }

    #[inline(never)]
    fn list_push(&mut self, list_val: Value, val: Value) {
        if let Some(list) = list_val.as_object() {
            let heap = &mut self.agent.heap;
            let i = heap.idx(list);
            let len = heap.dense_len(i);
            if heap.dense_set_len(i, len + 1) {
                heap.dense_set(i, len, val);
            }
        }
    }

    #[inline(never)]
    fn push_private_env(
        &mut self,
        script: u32,
        func: u32,
        scope: usize,
        f: &FunctionCode,
        keys: &[Key],
        env: Value,
    ) -> JsResult<ObjRef> {
        let Some(desc) = f.scopes.get(scope) else {
            return Err(self.internal("missing private scope description"));
        };
        let cached_shape = self
            .agent
            .scripts
            .get(script as usize)
            .and_then(|s| s.as_ref())
            .map_or(0, |s| s.env_shape(func, scope));
        let shape = if cached_shape != 0 {
            cached_shape
        } else {
            let shape = self.env_shape(desc, keys);
            if let Some(Some(linked)) = self.agent.scripts.get_mut(script as usize) {
                linked.set_env_shape(func, scope, shape);
            }
            shape
        };
        Ok(self.new_private_env(shape, desc, keys, env))
    }

    #[inline(never)]
    fn has_private(&mut self, pn_val: Value, obj_val: Value) -> JsResult<Value> {
        let Some(obj) = obj_val.as_object() else {
            return Err(self.type_error(
                "Cannot use 'in' operator to search for private member in a non-object",
            ));
        };
        let found = match pn_val.as_object() {
            Some(pn) => self.agent.heap.has_private_element(obj, pn),
            None => false,
        };
        Ok(Value::boolean(found))
    }

    /// ECMA-262 15.7.14 steps 7-17: validate heritage, create `proto` and
    /// 5-slot class constructor `F` with `length`, `prototype`, `proto.constructor`.
    #[inline(never)]
    fn create_class(
        &mut self,
        script: u32,
        ctor_unit: u32,
        env: Value,
        realm: u32,
        has_sc: bool,
        sc_val: Value,
    ) -> JsResult<(Value, Value)> {
        let (proto_parent, ctor_parent) = if !has_sc {
            (
                Value::object(self.intrinsic_in(realm, Intrinsic::ObjectPrototype)),
                Value::object(self.intrinsic_in(realm, Intrinsic::FunctionPrototype)),
            )
        } else if sc_val.is_null() {
            (
                Value::NULL,
                Value::object(self.intrinsic_in(realm, Intrinsic::FunctionPrototype)),
            )
        } else {
            if !self.is_constructor(sc_val) {
                return Err(self.type_error("Class extends value is not a constructor or null"));
            }
            let Some(sc_obj) = sc_val.as_object() else {
                return Err(self.type_error("Class extends value is not a constructor or null"));
            };
            let proto_key = PropKey::Key(self.agent.names.prototype);
            let pp = self.get(sc_obj, proto_key, sc_val)?;
            if !pp.is_object() && !pp.is_null() {
                return Err(
                    self.type_error("Class extends value does not have valid prototype property")
                );
            }
            (pp, sc_val)
        };
        let proto = self.new_object_with_proto(proto_parent);
        let f_obj = self.new_object_of(Kind::Closure, ctor_parent, 5);
        let heap = &mut self.agent.heap;
        heap.set_slot(f_obj, 0, Value::code(script, ctor_unit));
        heap.set_slot(f_obj, 1, env);
        heap.set_slot(f_obj, 2, Value::object(proto));
        heap.set_slot(f_obj, 3, Value::UNDEFINED);
        heap.set_slot(f_obj, 4, Value::UNDEFINED);
        let ctor_length = self
            .agent
            .scripts
            .get(script as usize)
            .and_then(|s| s.as_ref())
            .and_then(|s| s.code.head(ctor_unit))
            .map_or(0, |f| f.length);
        let length_key = PropKey::Key(self.agent.names.length);
        self.define_direct(
            f_obj,
            length_key,
            Value::from_u32(ctor_length),
            ATTR_CONFIGURABLE,
        );
        Ok((Value::object(f_obj), Value::object(proto)))
    }

    /// `super(...args)` (ECMA-262 13.3.7.1).
    #[inline(never)]
    fn super_call(
        &mut self,
        fi: usize,
        base: usize,
        a: usize,
        b: usize,
        is_spread: bool,
    ) -> JsResult<()> {
        let abs = base + a;
        let super_ctor = self.agent.regs[abs];
        let new_target = self.agent.regs[abs + 1];
        let callee = self.agent.regs[abs + 2];
        let this_env = self.agent.regs[abs + 3];
        let args: Vec<Value> = if is_spread {
            match self.agent.regs[abs + 4].as_object() {
                Some(list) => {
                    let heap = &self.agent.heap;
                    heap.dense(heap.idx(list)).to_vec()
                }
                None => Vec::new(),
            }
        } else {
            self.agent.regs[abs + 4..abs + 4 + b].to_vec()
        };
        if !self.is_constructor(super_ctor) {
            return Err(self.type_error("Super constructor is not a constructor"));
        }
        let mark = self.roots_mark();
        self.root(super_ctor);
        self.root(new_target);
        self.root(callee);
        self.root(this_env);
        let res = self.super_call_inner(fi, base, super_ctor, new_target, callee, this_env, &args);
        self.reset_roots(mark);
        let result = res?;
        self.agent.regs[abs] = result;
        Ok(())
    }

    /// Default derived class constructor body: forwards raw arguments without
    /// touching `Array.prototype[Symbol.iterator]`.
    #[inline(never)]
    fn default_super_call(&mut self, fi: usize, base: usize) -> JsResult<()> {
        let callee = self.agent.frames[fi].callee;
        let new_target = self.agent.frames[fi].new_target;
        let args = self.list_values(self.agent.frames[fi].args);
        let super_ctor = match callee.as_object() {
            Some(c) => self.get_prototype_of(c)?,
            None => Value::NULL,
        };
        if !self.is_constructor(super_ctor) {
            return Err(self.type_error("Super constructor is not a constructor"));
        }
        let mark = self.roots_mark();
        self.root(super_ctor);
        self.root(new_target);
        self.root(callee);
        let res = self.super_call_inner(
            fi,
            base,
            super_ctor,
            new_target,
            callee,
            Value::UNDEFINED,
            &args,
        );
        self.reset_roots(mark);
        res.map(|_| ())
    }

    #[allow(clippy::too_many_arguments)]
    fn super_call_inner(
        &mut self,
        fi: usize,
        base: usize,
        super_ctor: Value,
        new_target: Value,
        callee: Value,
        this_env: Value,
        args: &[Value],
    ) -> JsResult<Value> {
        let result = self.construct(super_ctor, args, new_target)?;
        self.root(result);
        // BindThisValue(result) — throws ReferenceError if already initialized.
        if let Some(env_obj) = this_env.as_object() {
            if !self.agent.heap.slot(env_obj, 1).is_uninit() {
                return Err(self.reference_error("Super constructor may only be called once"));
            }
            self.agent.heap.set_slot(env_obj, 1, result);
        } else if self.agent.frames[fi].flags & FRAME_THIS_IN_ENV != 0 {
            let Some(env_obj) = self.agent.regs[base - 1].as_object() else {
                return Err(self.internal("missing derived this environment"));
            };
            if !self.agent.heap.slot(env_obj, 1).is_uninit() {
                return Err(self.reference_error("Super constructor may only be called once"));
            }
            self.agent.heap.set_slot(env_obj, 1, result);
        } else {
            if !self.agent.regs[base - 1].is_uninit() {
                return Err(self.reference_error("Super constructor may only be called once"));
            }
            self.agent.regs[base - 1] = result;
        }
        // InitializeInstanceElements(result, callee)
        self.initialize_instance_elements(result, callee)?;
        Ok(result)
    }

    /// 7.3.34 InitializeInstanceElements ( O, constructor ).
    #[inline(never)]
    fn initialize_instance_elements(&mut self, receiver: Value, callee: Value) -> JsResult<()> {
        let Some(ctor) = callee.as_object() else {
            return Ok(());
        };
        if self.agent.heap.kind(ctor) != Kind::Closure {
            return Ok(());
        }
        let fields_val = self.agent.heap.slot(ctor, 3);
        let priv_methods_val = self.agent.heap.slot(ctor, 4);
        if fields_val.is_undefined() && priv_methods_val.is_undefined() {
            return Ok(());
        }
        let mark = self.roots_mark();
        self.root(receiver);
        self.root(fields_val);
        self.root(priv_methods_val);
        let res = self.initialize_instance_elements_inner(receiver, fields_val, priv_methods_val);
        self.reset_roots(mark);
        res
    }

    fn initialize_instance_elements_inner(
        &mut self,
        receiver: Value,
        fields_val: Value,
        priv_methods_val: Value,
    ) -> JsResult<()> {
        if !priv_methods_val.is_undefined() {
            let methods = self.list_values(priv_methods_val);
            for pn in methods {
                self.private_method_or_accessor_add(receiver, pn)?;
            }
        }
        if !fields_val.is_undefined() {
            let pairs = self.list_values(fields_val);
            let mut i = 0;
            while i + 1 < pairs.len() {
                self.define_class_field(receiver, pairs[i], pairs[i + 1])?;
                i += 2;
            }
        }
        Ok(())
    }

    /// Runs static fields and static initialization blocks in source order.
    #[inline(never)]
    fn run_static_elements(&mut self, cls: Value, list_val: Value) -> JsResult<()> {
        let mark = self.roots_mark();
        self.root(cls);
        self.root(list_val);
        let res = self.run_static_elements_inner(cls, list_val);
        self.reset_roots(mark);
        res
    }

    fn run_static_elements_inner(&mut self, cls: Value, list_val: Value) -> JsResult<()> {
        let pairs = self.list_values(list_val);
        let mut i = 0;
        while i + 1 < pairs.len() {
            let key = pairs[i];
            let init = pairs[i + 1];
            i += 2;
            if key.is_hole() {
                self.call(init, cls, &[])?;
            } else {
                self.define_class_field(cls, key, init)?;
            }
        }
        Ok(())
    }

    /// 7.3.33 DefineField ( receiver, fieldRecord ).
    fn define_class_field(&mut self, receiver: Value, key: Value, init: Value) -> JsResult<()> {
        let init_value = if !init.is_undefined() {
            self.call(init, receiver, &[key])?
        } else {
            Value::UNDEFINED
        };
        let Some(obj) = receiver.as_object() else {
            return Err(self.type_error("Cannot define class field on non-object"));
        };
        if let Some(pn) = key.as_object()
            && self.agent.heap.kind(pn) == Kind::PrivateName
        {
            if !self.agent.heap.add_private_element(obj, pn, init_value) {
                return Err(
                    self.type_error("Cannot initialize private field twice on the same object")
                );
            }
            return Ok(());
        }
        let mark = self.roots_mark();
        self.root(init_value);
        let res = self
            .to_property_key(key)
            .and_then(|pk| self.create_data_property_or_throw(obj, pk, init_value));
        self.reset_roots(mark);
        res
    }

    /// 7.3.30 PrivateMethodOrAccessorAdd ( O, method ).
    fn private_method_or_accessor_add(&mut self, receiver: Value, pn_val: Value) -> JsResult<()> {
        let Some(obj) = receiver.as_object() else {
            return Err(self.type_error("Cannot add private member to non-object"));
        };
        let Some(pn) = pn_val.as_object() else {
            return Err(self.internal("missing private name"));
        };
        if !self
            .agent
            .heap
            .add_private_element(obj, pn, Value::UNDEFINED)
        {
            return Err(
                self.type_error("Cannot initialize private methods of class twice on the same object")
            );
        }
        Ok(())
    }

    /// 7.3.27 PrivateGet ( O, P ).
    #[inline(never)]
    fn private_get(&mut self, receiver: Value, pn_val: Value) -> JsResult<Value> {
        let Some(obj) = receiver.as_object() else {
            return Err(self.type_error("Cannot read private member from non-object"));
        };
        let Some(pn) = pn_val.as_object() else {
            return Err(self.internal("missing private name"));
        };
        let Some(stored) = self.agent.heap.get_private_element(obj, pn) else {
            return Err(self.type_error(
                "Cannot read private member from an object whose class did not declare it",
            ));
        };
        let kind = self.agent.heap.slot(pn, 0).as_int().unwrap_or(PRIV_FIELD);
        match kind {
            PRIV_FIELD => Ok(stored),
            PRIV_METHOD => Ok(self.agent.heap.slot(pn, 2)),
            PRIV_ACCESSOR => {
                let getter = self.agent.heap.slot(pn, 2);
                if getter.is_undefined() {
                    return Err(self.type_error("Private accessor was defined without a getter"));
                }
                self.call(getter, receiver, &[])
            }
            _ => Ok(Value::UNDEFINED),
        }
    }

    /// 7.3.28 PrivateSet ( O, P, value ).
    #[inline(never)]
    fn private_set(&mut self, receiver: Value, pn_val: Value, value: Value) -> JsResult<()> {
        let Some(obj) = receiver.as_object() else {
            return Err(self.type_error("Cannot write private member to non-object"));
        };
        let Some(pn) = pn_val.as_object() else {
            return Err(self.internal("missing private name"));
        };
        if !self.agent.heap.has_private_element(obj, pn) {
            return Err(self.type_error(
                "Cannot write private member to an object whose class did not declare it",
            ));
        }
        let kind = self.agent.heap.slot(pn, 0).as_int().unwrap_or(PRIV_FIELD);
        match kind {
            PRIV_FIELD => {
                self.agent.heap.set_private_element(obj, pn, value);
                Ok(())
            }
            PRIV_METHOD => Err(self.type_error("Private method is not writable")),
            PRIV_ACCESSOR => {
                let setter = self.agent.heap.slot(pn, 3);
                if setter.is_undefined() {
                    return Err(self.type_error("Private accessor was defined without a setter"));
                }
                self.call(setter, receiver, &[value])?;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    // ----- generators -----

    #[cold]
    #[inline(never)]
    fn generator_closure_shape(&mut self, realm: u32) -> u32 {
        let shape = self.agent.realms[realm as usize].shapes.gen_closure;
        if shape != 0 {
            return shape;
        }
        let proto = self.intrinsic_in(realm, Intrinsic::GeneratorFunctionPrototype);
        let shape = self.agent.heap.shapes.root(Value::object(proto), 3);
        self.agent.realms[realm as usize].shapes.gen_closure = shape;
        shape
    }

    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn generator_start(
        &mut self,
        fi: usize,
        frame: &HotFrame,
        base: usize,
        nregs: usize,
        pc: u32,
        env: Value,
        async_gen: Option<usize>,
    ) -> JsResult<Value> {
        let whole = self.agent.frames[fi];
        let fallback = if async_gen.is_some() {
            Intrinsic::AsyncGeneratorPrototype
        } else {
            Intrinsic::GeneratorPrototype
        };
        let proto = self.prototype_from_constructor(whole.callee, fallback)?;
        self.agent.top = base + nregs;
        // An async generator's object is the record its own instructions
        // name: it goes into its register before the frame is saved.
        let queue = match async_gen {
            // No script runs from here on, so nothing is collected.
            Some(_) => Value::object(self.new_list(&[])),
            None => Value::UNDEFINED,
        };
        let mut saved_regs = Vec::new();
        if saved_regs.try_reserve(nregs).is_err() {
            return Err(self.terminate(Termination::OutOfMemory));
        }
        saved_regs.extend_from_slice(&self.agent.regs[base..base + nregs]);
        let data = GeneratorData {
            state: GenState::SuspendedStart,
            suspend: SuspendKind::Start,
            script: frame.script,
            func: frame.func,
            pc,
            env,
            callee: whole.callee,
            new_target: whole.new_target,
            args: whole.args,
            this: self.agent.regs[base - 1],
            flags: whole.flags & !FRAME_ENTRY,
            realm: frame.realm,
            regs: saved_regs,
            async_gen: async_gen.is_some(),
        };
        let slots = if async_gen.is_some() { 3 } else { 1 };
        let generator = self
            .agent
            .heap
            .alloc_generator_with(Value::object(proto), data, slots);
        if let Some(why) = self.agent.heap.poison() {
            return Err(self.poisoned(why));
        }
        if let Some(dst) = async_gen {
            let heap = &mut self.agent.heap;
            heap.set_slot(generator, 1, queue);
            heap.set_slot(generator, 2, Value::int(AGEN_SUSPENDED_START));
            if let Some(id) = heap.generator_id(generator)
                && let Some(g) = heap.generator_mut(id)
                && let Some(slot) = g.regs.get_mut(dst)
            {
                *slot = Value::object(generator);
            }
        }
        Ok(Value::object(generator))
    }

    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn generator_yield(
        &mut self,
        fi: usize,
        base: usize,
        nregs: usize,
        pc: u32,
        env: Value,
        val: Value,
        raw: bool,
        suspend: SuspendKind,
    ) -> JsResult<Value> {
        let Some(&generator) = self.agent.active_generators.last() else {
            return Err(self.internal("yield outside active generator"));
        };
        let Some(id) = self.agent.heap.generator_id(generator) else {
            return Err(self.internal("active generator missing state"));
        };
        let whole = self.agent.frames[fi];
        let this_val = self.agent.regs[base - 1];
        let result = if raw {
            val
        } else {
            crate::builtins::iter_result(self, val, false)
        };
        let saved = {
            let a = &mut *self.agent;
            a.heap
                .save_generator_regs(id, &a.regs[base..base + nregs])
        };
        if !saved {
            if let Some(why) = self.agent.heap.poison() {
                return Err(self.poisoned(why));
            }
            return Err(self.terminate(Termination::OutOfMemory));
        }
        if let Some(g) = self.agent.heap.generator_mut(id) {
            g.state = GenState::SuspendedYield;
            g.suspend = suspend;
            g.pc = pc;
            g.env = env;
            g.callee = whole.callee;
            g.new_target = whole.new_target;
            g.args = whole.args;
            g.this = this_val;
            g.flags = whole.flags & !FRAME_ENTRY;
        }
        if let Some(why) = self.agent.heap.poison() {
            return Err(self.poisoned(why));
        }
        self.agent.frames.pop();
        Ok(result)
    }

    /// One iteration of `yield*` (ECMA-262 15.5.5 step 7).
    /// Returns `(out_val, out_kind)` where `out_kind`: 0 = yield raw, 1 = done normal, 2 = done return.
    #[cold]
    #[inline(never)]
    fn yield_star_step(
        &mut self,
        received_val: Value,
        record_val: Value,
        received_kind: Value,
    ) -> JsResult<(Value, i32)> {
        let Some(record) = record_val.as_object() else {
            return Err(self.internal("yield* missing iterator record"));
        };
        let mark = self.roots_mark();
        self.root(record_val);
        self.root(received_val);
        let res = self.yield_star_step_inner(
            record,
            record_val,
            received_val,
            received_kind.as_int().unwrap_or(0),
        );
        self.reset_roots(mark);
        res
    }

    fn yield_star_step_inner(
        &mut self,
        record: ObjRef,
        record_val: Value,
        received_val: Value,
        kind: i32,
    ) -> JsResult<(Value, i32)> {
        let iterator = self.agent.heap.slot(record, 0);
        self.root(iterator);
        match kind {
            0 => {
                // Normal: Call(iteratorRecord.[[NextMethod]], iterator, « received.[[Value]] »)
                let next = self.agent.heap.slot(record, 1);
                let inner_result = self.call(next, iterator, &[received_val])?;
                let Some(obj) = inner_result.as_object() else {
                    return Err(self.type_error("Iterator result is not an object"));
                };
                self.root(inner_result);
                let done_key = PropKey::Key(self.agent.names.done);
                let done = self.get(obj, done_key, inner_result)?;
                if self.to_boolean(done) {
                    let value_key = PropKey::Key(self.agent.names.value);
                    let val = self.get(obj, value_key, inner_result)?;
                    Ok((val, 1))
                } else {
                    Ok((inner_result, 0))
                }
            }
            1 => {
                // Throw: GetMethod(iterator, "throw")
                let throw_key = PropKey::Key(self.agent.names.throw_);
                let throw_method = self.get_method(iterator, throw_key)?;
                if !throw_method.is_undefined() {
                    let inner_result = self.call(throw_method, iterator, &[received_val])?;
                    let Some(obj) = inner_result.as_object() else {
                        return Err(self.type_error("Iterator result is not an object"));
                    };
                    self.root(inner_result);
                    let done_key = PropKey::Key(self.agent.names.done);
                    let done = self.get(obj, done_key, inner_result)?;
                    if self.to_boolean(done) {
                        let value_key = PropKey::Key(self.agent.names.value);
                        let val = self.get(obj, value_key, inner_result)?;
                        Ok((val, 1))
                    } else {
                        Ok((inner_result, 0))
                    }
                } else {
                    // Step 7.b.iii: IteratorClose(iteratorRecord, NormalCompletion(empty)), then TypeError.
                    self.iterator_close(record_val, false)?;
                    Err(self.type_error("The iterator does not provide a 'throw' method"))
                }
            }
            _ => {
                // Return: GetMethod(iterator, "return")
                let return_key = PropKey::Key(self.agent.names.return_);
                let return_method = self.get_method(iterator, return_key)?;
                if return_method.is_undefined() {
                    return Ok((received_val, 2));
                }
                let inner_result = self.call(return_method, iterator, &[received_val])?;
                let Some(obj) = inner_result.as_object() else {
                    return Err(self.type_error("Iterator result is not an object"));
                };
                self.root(inner_result);
                let done_key = PropKey::Key(self.agent.names.done);
                let done = self.get(obj, done_key, inner_result)?;
                if self.to_boolean(done) {
                    let value_key = PropKey::Key(self.agent.names.value);
                    let val = self.get(obj, value_key, inner_result)?;
                    Ok((val, 2))
                } else {
                    Ok((inner_result, 0))
                }
            }
        }
    }

    /// Resumes a suspended generator (ECMA-262 27.5.3.3 / 27.5.3.4).
    /// Caller has validated that `generator` is `SuspendedStart` or `SuspendedYield`.
    #[inline(never)]
    pub(crate) fn resume_generator(
        &mut self,
        generator: ObjRef,
        kind: ResumeKind,
        arg: Value,
    ) -> JsResult<Value> {
        self.enter()?;
        let saved_top = self.agent.top;
        let saved_realm = self.agent.realm;
        let saved_depth = self.agent.frames.len();
        let root_mark = self.roots_mark();
        self.root(Value::object(generator));
        self.root(arg);

        let result =
            self.resume_generator_inner(generator, kind, arg, saved_top, saved_depth, false);

        self.agent.frames.truncate(saved_depth);
        self.agent.top = saved_top;
        self.agent.realm = saved_realm;
        self.reset_roots(root_mark);
        self.leave();
        result
    }

    fn resume_generator_inner(
        &mut self,
        generator: ObjRef,
        kind: ResumeKind,
        arg: Value,
        saved_top: usize,
        saved_depth: usize,
        is_async: bool,
    ) -> JsResult<Value> {
        self.agent.budget -= 1;
        if self.agent.budget <= 0 || self.agent.heap.gc_pending {
            self.safepoint()?;
        }
        let Some(id) = self.agent.heap.generator_id(generator) else {
            return Err(self.internal("generator missing state"));
        };
        let (
            script,
            func,
            pc,
            env,
            callee,
            new_target,
            args_val,
            this_val,
            flags,
            gen_realm,
            suspend,
        ) = {
            let Some(g) = self.agent.heap.generator(id) else {
                return Err(self.internal("generator state missing"));
            };
            (
                g.script,
                g.func,
                g.pc,
                g.env,
                g.callee,
                g.new_target,
                g.args,
                g.this,
                g.flags,
                g.realm,
                g.suspend,
            )
        };
        let nregs = self
            .agent
            .scripts
            .get(script as usize)
            .and_then(|s| s.as_ref())
            .and_then(|s| s.code.function(func))
            .map_or(1, |f| f.nregs) as usize;
        let abs = saved_top;
        let base = abs + 2;
        if self.agent.frames.len() >= self.agent.limits.max_frames
            || !self.agent.ensure_regs(base + nregs + HEADROOM)
        {
            return Err(self.stack_overflow());
        }
        {
            let a = &mut *self.agent;
            a.regs[abs] = Value::UNDEFINED;
            a.regs[abs + 1] = this_val;
            if let Some(g) = a.heap.generator_mut(id) {
                let copy_len = g.regs.len().min(nregs);
                a.regs[base..base + copy_len].copy_from_slice(&g.regs[..copy_len]);
                if copy_len < nregs {
                    a.regs[base + copy_len..base + nregs].fill(Value::UNDEFINED);
                }
                g.regs.clear();
                g.state = GenState::Executing;
            }
        }

        let mut resume_pc = pc;
        let mut throw_on_entry = false;
        match (kind, suspend) {
            (ResumeKind::Next, SuspendKind::Start) => {}
            (ResumeKind::Next, SuspendKind::Yield { dst, .. }) => {
                self.agent.regs[base + dst as usize] = arg;
            }
            (ResumeKind::Next, SuspendKind::YieldRaw { val_reg, kind_reg }) => {
                self.agent.regs[base + val_reg as usize] = arg;
                self.agent.regs[base + kind_reg as usize] = Value::int(0);
            }
            (ResumeKind::Return, SuspendKind::Yield { dst, return_pc }) => {
                self.agent.regs[base + dst as usize] = arg;
                resume_pc = return_pc;
            }
            (ResumeKind::Return, SuspendKind::YieldRaw { val_reg, kind_reg }) => {
                self.agent.regs[base + val_reg as usize] = arg;
                self.agent.regs[base + kind_reg as usize] = Value::int(2);
            }
            (ResumeKind::Throw, SuspendKind::Yield { .. }) => {
                throw_on_entry = true;
            }
            (ResumeKind::Throw, SuspendKind::YieldRaw { val_reg, kind_reg }) => {
                self.agent.regs[base + val_reg as usize] = arg;
                self.agent.regs[base + kind_reg as usize] = Value::int(1);
            }
            (ResumeKind::Next, SuspendKind::Await { dst }) => {
                self.agent.regs[base + dst as usize] = arg;
            }
            (ResumeKind::Throw, SuspendKind::Await { .. }) => {
                throw_on_entry = true;
            }
            (ResumeKind::Next, SuspendKind::AwaitReturn { dst, return_pc }) => {
                self.agent.regs[base + dst as usize] = arg;
                resume_pc = return_pc;
            }
            (ResumeKind::Throw, SuspendKind::AwaitReturn { .. }) => {
                throw_on_entry = true;
            }
            (ResumeKind::Next, SuspendKind::AwaitReturnRaw { val_reg, kind_reg }) => {
                self.agent.regs[base + val_reg as usize] = arg;
                self.agent.regs[base + kind_reg as usize] = Value::int(2);
            }
            (ResumeKind::Throw, SuspendKind::AwaitReturnRaw { val_reg, kind_reg }) => {
                self.agent.regs[base + val_reg as usize] = arg;
                self.agent.regs[base + kind_reg as usize] = Value::int(1);
            }
            (
                ResumeKind::Return,
                SuspendKind::Await { .. }
                | SuspendKind::AwaitReturn { .. }
                | SuspendKind::AwaitReturnRaw { .. },
            ) => {
                self.agent.heap.complete_generator(generator);
                return Err(self.internal("return into an awaiting async function"));
            }
            (_, SuspendKind::Start) => {
                self.agent.heap.complete_generator(generator);
                return Err(self.internal("invalid resume at generator start"));
            }
        }

        self.agent.frames.push(Frame {
            script,
            func,
            pc: resume_pc,
            base: base as u32,
            env,
            callee,
            new_target,
            args: args_val,
            flags: flags | FRAME_ENTRY,
            realm: gen_realm,
        });
        self.agent.top = base + nregs;
        if !is_async {
            self.agent.active_generators.push(generator);
        }

        let run_result = if throw_on_entry {
            self.agent.pending = arg;
            if self.unwind() {
                self.run()
            } else {
                Err(Thrown::Exception)
            }
        } else {
            self.run()
        };

        if !is_async {
            self.agent.active_generators.pop();
        }
        self.agent.frames.truncate(saved_depth);
        if is_async {
            return run_result;
        }

        match run_result {
            Ok(val) => {
                let suspended = self
                    .agent
                    .heap
                    .generator(id)
                    .is_some_and(|g| g.state == GenState::SuspendedYield);
                if suspended {
                    Ok(val)
                } else {
                    self.agent.heap.complete_generator(generator);
                    self.agent.realm = gen_realm;
                    Ok(crate::builtins::iter_result(self, val, true))
                }
            }
            Err(err) => {
                self.agent.heap.complete_generator(generator);
                Err(err)
            }
        }
    }

    // ----- async functions -----

    /// Resumes the suspended frame of an async function after an `await`
    /// (the job of 27.7.5.3 Await steps 3 and 5): with the fulfilled value
    /// (`ResumeKind::Next`) or by throwing the rejection reason
    /// (`ResumeKind::Throw`). The frame runs until its next `await` or
    /// until it settles its promise.
    pub(crate) fn resume_async(
        &mut self,
        record: ObjRef,
        kind: ResumeKind,
        arg: Value,
    ) -> JsResult<()> {
        let Some(id) = self.agent.heap.generator_id(record) else {
            return Err(self.internal("async continuation without a frame"));
        };
        let waiting = self.agent.heap.generator(id).is_some_and(|g| {
            g.state == GenState::SuspendedYield
                && matches!(
                    g.suspend,
                    SuspendKind::Await { .. }
                        | SuspendKind::AwaitReturn { .. }
                        | SuspendKind::AwaitReturnRaw { .. }
                )
        });
        if !waiting {
            return Err(self.internal("async function resumed while not awaiting"));
        }
        self.resume_async_frame(record, kind, arg)
    }

    /// Runs the saved frame of an async function or async generator from
    /// where it stopped, until it suspends again or ends.
    pub(crate) fn resume_async_frame(
        &mut self,
        record: ObjRef,
        kind: ResumeKind,
        arg: Value,
    ) -> JsResult<()> {
        let is_async_gen = self
            .agent
            .heap
            .generator_id(record)
            .and_then(|id| self.agent.heap.generator(id))
            .is_some_and(|g| g.async_gen);
        self.enter()?;
        let saved_top = self.agent.top;
        let saved_realm = self.agent.realm;
        let saved_depth = self.agent.frames.len();
        let root_mark = self.roots_mark();
        self.root(Value::object(record));
        self.root(arg);
        let result = self.resume_generator_inner(record, kind, arg, saved_top, saved_depth, true);
        self.agent.frames.truncate(saved_depth);
        self.agent.top = saved_top;
        self.agent.realm = saved_realm;
        let result = match result {
            Ok(_) => Ok(()),
            // The body's own handler catches every exception; one that
            // still gets out rejects the promise all the same.
            Err(Thrown::Exception) => {
                let reason = self.take_exception();
                self.root(reason);
                if is_async_gen {
                    self.async_gen_complete(Value::object(record), reason, true)
                } else {
                    self.async_settle(Value::object(record), reason, true)
                        .map(|_| ())
                }
            }
            Err(Thrown::Terminate) => Err(Thrown::Terminate),
        };
        self.reset_roots(root_mark);
        self.leave();
        result
    }

    #[cold]
    #[inline(never)]
    fn async_gen_closure_shape(&mut self, realm: u32) -> u32 {
        let shape = self.agent.realms[realm as usize].shapes.async_gen_closure;
        if shape != 0 {
            return shape;
        }
        let proto = self.intrinsic_in(realm, Intrinsic::AsyncGeneratorFunctionPrototype);
        let shape = self.agent.heap.shapes.root(Value::object(proto), 3);
        self.agent.realms[realm as usize].shapes.async_gen_closure = shape;
        shape
    }

    #[cold]
    #[inline(never)]
    fn async_closure_shape(&mut self, realm: u32) -> u32 {
        let shape = self.agent.realms[realm as usize].shapes.async_closure;
        if shape != 0 {
            return shape;
        }
        let proto = self.intrinsic_in(realm, Intrinsic::AsyncFunctionPrototype);
        let shape = self.agent.heap.shapes.root(Value::object(proto), 3);
        self.agent.realms[realm as usize].shapes.async_closure = shape;
        shape
    }

    /// `op::AsyncStart`: the record of the frame of a starting async
    /// function and its promise (27.7.5.1 AsyncFunctionStart, with the
    /// capability of 10.2.1.4 step 1 made from `%Promise%`).
    #[cold]
    #[inline(never)]
    fn async_start(&mut self, fi: usize, frame: &HotFrame, env: Value) -> JsResult<Value> {
        let whole = self.agent.frames[fi];
        let promise = self.new_promise_in(frame.realm);
        let mark = self.roots_mark();
        self.root(Value::object(promise));
        let data = GeneratorData {
            state: GenState::Executing,
            suspend: SuspendKind::Start,
            script: frame.script,
            func: frame.func,
            pc: 0,
            env,
            callee: whole.callee,
            new_target: whole.new_target,
            args: whole.args,
            this: Value::UNDEFINED,
            flags: whole.flags & !FRAME_ENTRY,
            realm: frame.realm,
            regs: Vec::new(),
            async_gen: false,
        };
        let record = self.agent.heap.alloc_generator_with(Value::NULL, data, 2);
        self.reset_roots(mark);
        if let Some(why) = self.agent.heap.poison() {
            return Err(self.poisoned(why));
        }
        self.agent.heap.set_slot(record, 1, Value::object(promise));
        Ok(Value::object(record))
    }

    /// The promise of an async frame record.
    fn async_promise(&mut self, record: Value) -> JsResult<ObjRef> {
        if let Some(r) = record.as_object()
            && self.agent.heap.generator_id(r).is_some()
            && let Some(p) = self.agent.heap.slot(r, 1).as_object()
        {
            return Ok(p);
        }
        Err(self.internal("async frame record expected"))
    }

    /// `op::Await` after the reactions are in place: saves the frame into
    /// its record (like `generator_yield`) and returns the promise of the
    /// async function, which the caller receives if this was the first
    /// part of the body.
    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn async_suspend(
        &mut self,
        fi: usize,
        base: usize,
        nregs: usize,
        pc: u32,
        env: Value,
        record: Value,
        suspend: SuspendKind,
    ) -> JsResult<Value> {
        let Some(id) = record.as_object().and_then(|r| self.agent.heap.generator_id(r)) else {
            return Err(self.internal("async frame record expected"));
        };
        let is_async_gen = self.agent.heap.generator(id).is_some_and(|g| g.async_gen);
        let promise = if is_async_gen {
            Value::UNDEFINED
        } else {
            Value::object(self.async_promise(record)?)
        };
        let whole = self.agent.frames[fi];
        let this_val = self.agent.regs[base - 1];
        let saved = {
            let a = &mut *self.agent;
            a.heap.save_generator_regs(id, &a.regs[base..base + nregs])
        };
        if !saved {
            if let Some(why) = self.agent.heap.poison() {
                return Err(self.poisoned(why));
            }
            return Err(self.terminate(Termination::OutOfMemory));
        }
        if let Some(g) = self.agent.heap.generator_mut(id) {
            g.state = GenState::SuspendedYield;
            g.suspend = suspend;
            g.pc = pc;
            g.env = env;
            g.callee = whole.callee;
            g.new_target = whole.new_target;
            g.args = whole.args;
            g.this = this_val;
            g.flags = whole.flags & !FRAME_ENTRY;
        }
        if let Some(why) = self.agent.heap.poison() {
            return Err(self.poisoned(why));
        }
        Ok(promise)
    }

    /// `op::AsyncReturn`: the end of an async function body (27.7.5.2
    /// AsyncBlockStart step 3): its promise is resolved with the returned
    /// value, or rejected with the exception that ended it.
    #[cold]
    #[inline(never)]
    fn async_settle(&mut self, record: Value, value: Value, reject: bool) -> JsResult<Value> {
        let promise = self.async_promise(record)?;
        if let Some(r) = record.as_object() {
            self.agent.heap.complete_generator(r);
        }
        let mark = self.roots_mark();
        self.root(Value::object(promise));
        self.root(value);
        let result = if reject {
            self.reject_promise(promise, value)
        } else {
            self.resolve_promise(promise, value)
        };
        self.reset_roots(mark);
        result?;
        Ok(Value::object(promise))
    }

    // ----- eval -----

    /// 19.2.1.1 PerformEval for a direct eval: compiles `source` and
    /// pushes a frame for it, whose result goes to `regs[abs]`.
    #[inline(never)]
    fn push_eval_frame(&mut self, abs: usize, source: StrRef, caller: &EvalCaller) -> JsResult<()> {
        let text = self.agent.heap.str_lossy(source);
        self.ensure_can_compile_strings("", &text, true)?;
        let private_names = self.collect_private_names_in_env(caller.env);
        let context = crate::EvalContext {
            strict: caller.strict,
            in_function: caller.in_function,
            in_method: caller.in_method,
            in_derived_constructor: caller.in_derived_constructor,
            in_class_field_initializer: caller.in_class_field_initializer,
        };
        let script = match crate::compile::compile_eval(&text, context, &private_names) {
            Ok(script) => script,
            Err(error) => return Err(self.compile_error(&error)),
        };
        let realm = self.agent.realm;
        let index = self.agent.link(&script, realm);
        let caller_module = self.active_module();
        if let Some(Some(linked)) = self.agent.scripts.get_mut(index as usize) {
            linked.module = caller_module;
        }
        let Some(Some(linked)) = self.agent.scripts.get(index as usize) else {
            return Err(self.internal("script was not linked"));
        };
        let (code, keys) = (Arc::clone(&linked.code), Arc::clone(&linked.keys));
        let Some(top) = code.function(0) else {
            return Err(self.internal("empty script"));
        };
        if !top.flags.has(CodeFlags::STRICT)
            && let Some(decls) = top.decls.as_deref()
        {
            self.eval_declaration_checks(decls, &keys, caller.env)?;
        }
        let base = abs + 2;
        if self.agent.frames.len() >= self.agent.limits.max_frames
            || !self.agent.ensure_regs(base + top.nregs as usize + HEADROOM)
        {
            return Err(self.stack_overflow());
        }
        let eval_flags = if caller.in_derived_constructor {
            FRAME_THIS_IN_ENV
        } else {
            0
        };
        self.agent.regs[abs + 1] = caller.this;
        self.agent.frames.push(Frame {
            script: index,
            func: 0,
            pc: 0,
            base: base as u32,
            env: caller.env,
            callee: caller.callee,
            new_target: caller.new_target,
            args: Value::UNDEFINED,
            flags: eval_flags,
            realm,
        });
        Ok(())
    }
}

/// `x ** y` (6.1.6.1.3 Number::exponentiate).
pub(crate) fn power(x: f64, y: f64) -> f64 {
    if y.is_nan() || (x.abs() == 1.0 && y.is_infinite()) {
        return f64::NAN;
    }
    x.powf(y)
}

/// Does the relation (0 `<`, 1 `<=`, 2 `>`, 3 `>=`) hold for this
/// ordering?
#[inline]
fn holds(relation: u8, order: Option<Ordering>) -> bool {
    matches!(
        (relation, order),
        (0, Some(Ordering::Less))
            | (1, Some(Ordering::Less | Ordering::Equal))
            | (2, Some(Ordering::Greater))
            | (3, Some(Ordering::Greater | Ordering::Equal))
    )
}
