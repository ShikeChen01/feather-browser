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

use super::native::{Args, NativeKind};
use super::object::Descriptor;
use super::{
    Cx, FRAME_CONSTRUCT, FRAME_ENTRY, Frame, GLOBAL_IN_ENV, GLOBAL_SLOT, GLOBAL_WRITABLE,
    GlobalCache, Intrinsic, JsResult, Termination, Thrown,
};
use crate::bytecode::{
    CodeFlags, FunctionCode, Script, ScriptCode, ins_a, ins_b, ins_bx, ins_c, ins_op, ins_sax,
    ins_sbx, op,
};
use crate::heap::shape::{ATTR_ACCESSOR, ATTR_CONFIGURABLE, ATTR_HIDDEN, ATTR_WRITABLE};
use crate::heap::{F_K1, F_LAZY, F_SPARSE, Key, Kind, PropKey, WellKnown};
use crate::value::{ObjRef, StrRef, Value, to_int32};
use std::cmp::Ordering;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

/// Registers kept available past the base of a frame, beyond its own.
const HEADROOM: usize = 264;

/// The script whose code is running, kept by the loop so that a call
/// within one script touches no reference count.
type CachedScript = (u32, Arc<ScriptCode>, Arc<[Key]>, GlobalCache);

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
    pub env: Value,
    pub this: Value,
    pub new_target: Value,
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
        if code.functions.len() >= 1 << 22 {
            return Err(self.range_error("Script has too many functions"));
        }
        if let Some(decls) = code.functions.first().and_then(|f| f.decls.as_deref()) {
            self.global_declaration_instantiation(decls, &keys)?;
        }
        let this = Value::object(self.global_object());
        self.run_top(index, Value::UNDEFINED, this, Value::UNDEFINED)
    }

    /// Runs the top-level code of linked script `index` to completion.
    fn run_top(
        &mut self,
        index: u32,
        env: Value,
        this: Value,
        new_target: Value,
    ) -> JsResult<Value> {
        let Some(Some(linked)) = self.agent.scripts.get(index as usize) else {
            return Err(self.internal("script was not linked"));
        };
        let nregs = linked.code.functions.first().map_or(1, |f| f.nregs) as usize;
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
        let script = match crate::compile::compile_eval(&text, crate::EvalContext::default()) {
            Ok(script) => script,
            Err(error) => return Err(self.compile_error(&error)),
        };
        self.enter()?;
        let saved_top = self.agent.top;
        let realm = self.agent.realm;
        let index = self.agent.link(&script, realm);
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
        if let Some(top) = code.functions.first()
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
                    let Some(f) = linked.code.functions.get(func as usize) else {
                        return Err(self.internal("closure of a missing function"));
                    };
                    let (flags, nregs, nparams, realm) =
                        (f.flags, f.nregs as usize, f.nparams as usize, linked.realm);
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
                        // 10.2.2 [[Construct]]: the new object.
                        let proto =
                            self.prototype_from_constructor(target, Intrinsic::ObjectPrototype)?;
                        let this = self.new_object_with_proto(Value::object(proto));
                        self.agent.regs[abs + 1] = Value::object(this);
                        frame_flags = FRAME_CONSTRUCT;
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
                _ => return Err(self.not_callable(callee, new_target.is_some())),
            }
        }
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
                .and_then(|s| s.code.functions.get(frame.func as usize))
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
                ));
            }
            let Some((_, script, keys, globals)) = cached.as_ref() else {
                return Err(self.internal("no script"));
            };
            let Some(f) = script.functions.get(frame.func as usize) else {
                self.unwind_all();
                return Err(self.internal("frame of a missing function"));
            };
            let code = &f.code[..];
            let base = frame.base as usize;
            let nregs = f.nregs as usize;
            let strict = f.flags.has(CodeFlags::STRICT);
            let mut pc = frame.pc as usize;
            let mut env = frame.env;
            self.agent.top = base + nregs;
            self.agent.realm = frame.realm;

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
                    self.collect();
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
                    op::LoadThis => reg!(a) = self.agent.regs[base - 1],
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
                            .and_then(|s| s.env_shapes.get(frame.func as usize))
                            .and_then(|shapes| shapes.get(scope))
                            .copied()
                            .unwrap_or(0);
                        let shape = if cached_shape != 0 {
                            cached_shape
                        } else {
                            let shape = self.env_shape(desc, keys);
                            if let Some(Some(linked)) =
                                self.agent.scripts.get_mut(frame.script as usize)
                                && let Some(slot) = linked
                                    .env_shapes
                                    .get_mut(frame.func as usize)
                                    .and_then(|shapes| shapes.get_mut(scope))
                            {
                                *slot = shape;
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
                            tri!(self.set_global(key!(x), value, strict, cache));
                        }
                    }
                    op::InitGlobal => {
                        let k = key!(ext!());
                        self.init_global(k, reg!(a));
                    }
                    op::GetName => {
                        let k = key!(ext!());
                        reg!(a) = tri!(self.get_name(env, k, false, strict)).0;
                    }
                    op::GetNameT => {
                        let k = key!(ext!());
                        reg!(a) = tri!(self.get_name(env, k, true, strict)).0;
                    }
                    op::GetNameCall => {
                        let k = key!(ext!());
                        let (value, this) = tri!(self.get_name(env, k, false, strict));
                        reg!(a) = value;
                        reg!(a + 1) = this;
                    }
                    op::SetName => {
                        let k = key!(ext!());
                        tri!(self.set_name(env, k, reg!(a), strict));
                    }
                    op::ResolveName => {
                        let k = key!(ext!());
                        reg!(a) = tri!(self.resolve_name(env, k));
                    }
                    op::PutName => {
                        let k = key!(ext!());
                        tri!(self.put_name(reg!(b), k, reg!(a), strict));
                    }
                    op::GetNameFrom => {
                        let k = key!(ext!());
                        reg!(a) = tri!(self.get_name_from(reg!(b), k, strict));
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
                        let k = site!();
                        reg!(a) = tri!(self.get_field(reg!(b), k));
                    }
                    op::SetField => {
                        let k = site!();
                        tri!(self.put_field(reg!(a), k, reg!(b), strict));
                    }
                    op::GetIndex => {
                        reg!(a) = tri!(self.get_index(reg!(b), reg!(c)));
                    }
                    op::SetIndex => {
                        tri!(self.put_index(reg!(a), reg!(b), reg!(c), strict));
                    }
                    op::DeleteField => {
                        let k = site!();
                        reg!(a) = tri!(self.delete_value(reg!(b), PropKey::Key(k), strict));
                    }
                    op::DeleteIndex => {
                        let base_value = reg!(b);
                        if base_value.is_nullish() {
                            let what = self.display(base_value);
                            break 'run self
                                .type_error(&format!("Cannot convert {what} to object"));
                        }
                        let k = tri!(self.to_property_key(reg!(c)));
                        reg!(a) = tri!(self.delete_value(base_value, k, strict));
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
                        let shape = self.agent.realms[frame.realm as usize].shapes.closure;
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
                            if tri!(self.invoke_at(abs, b, None)) {
                                continue 'frame;
                            }
                            self.agent.top = base + nregs;
                        } else {
                            let argument = if b > 0 {
                                self.agent.regs[abs + 2]
                            } else {
                                Value::UNDEFINED
                            };
                            match argument.as_string() {
                                None => self.agent.regs[abs] = argument,
                                Some(source) => {
                                    let caller = EvalCaller {
                                        strict,
                                        in_function: f.flags.has(CodeFlags::IN_FUNCTION),
                                        env,
                                        this: reg!(c),
                                        new_target: reg!(c + 1),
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
                            value = self.agent.regs[base - 1];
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
                        let result = self.get_iterator(reg!(b));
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
                if rec.has(F_LAZY) || (is_length && rec.kind() == Kind::Array) {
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
            let value = heap.dense_get(heap.idx(o), index as u32);
            if !value.is_hole() && !value.is_internal() {
                return Ok(value);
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
            if let Some(prop) = self.get_own_property(from, key)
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
            .functions
            .get(func as usize)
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
    /// visited, its key list, the position in it, the first object.
    fn for_in_prepare(&mut self, value: Value) -> JsResult<Value> {
        let state = self.new_object_of(Kind::ForIn, Value::NULL, 4);
        if !value.is_nullish() {
            let object = Value::object(self.to_object(value)?);
            let heap = &mut self.agent.heap;
            heap.set_slot(state, 0, object);
            heap.set_slot(state, 3, object);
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
            let heap = &mut self.agent.heap;
            let position = heap.slot(state, 2).as_int().unwrap_or(0) as u32;
            let li = heap.idx(list_object);
            if position >= heap.dense_len(li) {
                let proto = heap.prototype(heap.idx(object));
                heap.set_slot(state, 0, proto);
                heap.set_slot(state, 1, Value::UNDEFINED);
                self.tick()?;
                continue;
            }
            let name = heap.dense_get(li, position);
            heap.set_slot(state, 2, Value::int(position as i32 + 1));
            let first = heap.slot(state, 3);
            let key = self.to_property_key(name)?;
            let Some(prop) = self.get_own_property(object, key) else {
                continue;
            };
            if !prop.enumerable() {
                continue;
            }
            // Shadowed by an object nearer the start of the chain?
            let mut shadowed = false;
            let mut earlier = first;
            while let Some(e) = earlier.as_object() {
                if e == object {
                    break;
                }
                if self.get_own_property(e, key).is_some() {
                    shadowed = true;
                    break;
                }
                let heap = &self.agent.heap;
                earlier = heap.prototype(heap.idx(e));
            }
            if !shadowed {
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

    // ----- eval -----

    /// 19.2.1.1 PerformEval for a direct eval: compiles `source` and
    /// pushes a frame for it, whose result goes to `regs[abs]`.
    #[inline(never)]
    fn push_eval_frame(&mut self, abs: usize, source: StrRef, caller: &EvalCaller) -> JsResult<()> {
        let text = self.agent.heap.str_lossy(source);
        let context = crate::EvalContext {
            strict: caller.strict,
            in_function: caller.in_function,
            ..crate::EvalContext::default()
        };
        let script = match crate::compile::compile_eval(&text, context) {
            Ok(script) => script,
            Err(error) => return Err(self.compile_error(&error)),
        };
        let realm = self.agent.realm;
        let index = self.agent.link(&script, realm);
        let Some(Some(linked)) = self.agent.scripts.get(index as usize) else {
            return Err(self.internal("script was not linked"));
        };
        let (code, keys) = (Arc::clone(&linked.code), Arc::clone(&linked.keys));
        let Some(top) = code.functions.first() else {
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
        self.agent.regs[abs + 1] = caller.this;
        self.agent.frames.push(Frame {
            script: index,
            func: 0,
            pc: 0,
            base: base as u32,
            env: caller.env,
            callee: Value::UNDEFINED,
            new_target: caller.new_target,
            args: Value::UNDEFINED,
            flags: 0,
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
