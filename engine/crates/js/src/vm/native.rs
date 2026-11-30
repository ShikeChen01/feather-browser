//! The native interface: how built-in functions are written in Rust.
//!
//! A native function is a plain `fn` with the signature [`NativeFn`],
//! described by a static [`NativeSpec`] (name, `length`, whether it can be
//! called with `new`). Function objects are made from specs, usually a
//! table at a time with [`Cx::define_functions`].
//!
//! The rules a native function lives by:
//!
//! 1. **Arguments** are read with `args.get(cx, i)` (undefined when
//!    absent). `this` is passed separately. In a constructor
//!    `args.new_target` is the `new.target` (undefined in a plain call).
//! 2. **Errors**: return `Err(cx.type_error("..."))` and the like, and pass
//!    on every error of the operations you call with `?`. Never panic.
//! 3. **Calling script**: `cx.call`, `cx.construct`, and everything that
//!    may call a getter, a `valueOf`, a callback: `cx.get`, `cx.set`,
//!    `cx.to_number`, `cx.to_string`, ... In other words nearly anything
//!    that takes `&mut Cx` and returns a `JsResult`.
//! 4. **Garbage collection** happens only while script runs. A function
//!    that calls no script needs to do nothing. Across a call into script,
//!    `this`, the arguments and everything reachable from them stay alive;
//!    a value you made or fetched yourself and still need afterwards must
//!    be kept alive with `cx.root(value)` (until the function returns) —
//!    or, simpler, stored into an object that is itself alive. A stale
//!    reference is detected and stops the script; it is never undefined
//!    behaviour. The stress mode (`Agent::set_gc_stress`) makes a missing
//!    root fail on the first run.
//! 5. **Long loops** that call no script call `cx.tick()?` once per
//!    iteration so that the budget still stops them.
//! 6. **Recursion in Rust** over a structure the script built (nested
//!    arrays, a chain of bound functions) calls `cx.check_stack()?` once
//!    per level.
//!
//! A complete example, `Array.prototype.map` without species:
//!
//! ```ignore
//! fn array_map(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
//!     let object = cx.to_object(this)?;
//!     let length = cx.length_of(object)?;
//!     let callback = args.get(cx, 0);
//!     if !cx.is_callable(callback) {
//!         return Err(cx.type_error("callback is not a function"));
//!     }
//!     let this_arg = args.get(cx, 1);
//!     // `result` is not reachable from anything yet: root it, since the
//!     // callback runs script. `object` came from `this` (or is a fresh
//!     // wrapper, so root it as well).
//!     let result = cx.new_array(0);
//!     cx.root(Value::object(result));
//!     cx.root(Value::object(object));
//!     for index in 0..length {
//!         let key = cx.index_key(index);
//!         if cx.has_property(object, key)? {
//!             let value = cx.get_of(object, key)?;
//!             // `value` is passed to the call, which keeps it alive.
//!             let mapped = cx.call(
//!                 callback,
//!                 this_arg,
//!                 &[value, Value::number(index as f64), Value::object(object)],
//!             )?;
//!             // Stored at once: no root needed for `mapped`.
//!             cx.create_data_property_or_throw(result, key, mapped)?;
//!         }
//!     }
//!     Ok(Value::object(result))
//! }
//!
//! static ARRAY_PROTOTYPE: &[NativeSpec] = &[
//!     NativeSpec::function("map", 1, array_map),
//!     // ...
//! ];
//!
//! // In the function that creates the intrinsic:
//! cx.define_functions(array_prototype, ARRAY_PROTOTYPE);
//! ```

use super::{Cx, FRAME_ENTRY, Intrinsic, JsResult};
use crate::heap::shape::{ATTR_CONFIGURABLE, ATTR_HIDDEN};
use crate::heap::{Kind, PropKey};
use crate::value::{ObjRef, Value};

/// A built-in function.
pub type NativeFn = fn(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value>;

/// What kind of function a native is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NativeKind {
    /// Callable only.
    Function,
    /// Callable and constructible (`args.new_target` tells which).
    Constructor,
    /// `Function.prototype.call`, which the interpreter performs itself.
    Call,
    /// `Function.prototype.apply`, likewise.
    Apply,
}

/// The static description of a built-in function.
pub struct NativeSpec {
    pub name: &'static str,
    /// The `length` property.
    pub length: u8,
    pub func: NativeFn,
    pub kind: NativeKind,
}

impl NativeSpec {
    pub const fn function(name: &'static str, length: u8, func: NativeFn) -> NativeSpec {
        NativeSpec {
            name,
            length,
            func,
            kind: NativeKind::Function,
        }
    }

    pub const fn constructor(name: &'static str, length: u8, func: NativeFn) -> NativeSpec {
        NativeSpec {
            name,
            length,
            func,
            kind: NativeKind::Constructor,
        }
    }

    pub(crate) fn is_constructor(&self) -> bool {
        self.kind == NativeKind::Constructor
    }
}

/// The arguments of a native call. They live in the register file, which
/// keeps them alive for the duration of the call.
#[derive(Clone, Copy)]
pub struct Args {
    pub(crate) base: u32,
    pub(crate) len: u32,
    /// `new.target` when called with `new`, else undefined.
    pub new_target: Value,
    /// The function object being called.
    pub callee: ObjRef,
}

impl Args {
    #[inline]
    pub fn len(&self) -> usize {
        self.len as usize
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Argument `index`, or undefined.
    #[inline]
    pub fn get(&self, cx: &Cx<'_>, index: usize) -> Value {
        if index < self.len as usize {
            cx.agent
                .regs
                .get(self.base as usize + index)
                .copied()
                .unwrap_or(Value::UNDEFINED)
        } else {
            Value::UNDEFINED
        }
    }

    /// Was the function called with `new`?
    #[inline]
    pub fn is_construct(&self) -> bool {
        !self.new_target.is_undefined()
    }

    /// The arguments from `start` on, copied.
    pub fn rest(&self, cx: &Cx<'_>, start: usize) -> Vec<Value> {
        (start..self.len as usize)
            .map(|i| self.get(cx, i))
            .collect()
    }

    /// A value captured when the function object was made
    /// (`Cx::native_function_with`).
    pub fn captured(&self, cx: &Cx<'_>, index: usize) -> Value {
        let heap = &cx.agent.heap;
        let shape = heap.objects[heap.idx(self.callee)].shape;
        let reserved = usize::from(heap.shapes.get(shape).reserved);
        if NATIVE_SLOTS + index < reserved {
            heap.slot(self.callee, NATIVE_SLOTS + index)
        } else {
            Value::UNDEFINED
        }
    }

    /// Updates a captured slot on the running native function object.
    pub(crate) fn set_captured(&self, cx: &mut Cx<'_>, index: usize, value: Value) {
        let heap = &mut cx.agent.heap;
        let shape = heap.objects[heap.idx(self.callee)].shape;
        let reserved = usize::from(heap.shapes.get(shape).reserved);
        if NATIVE_SLOTS + index < reserved {
            heap.set_slot(self.callee, NATIVE_SLOTS + index, value);
        }
    }
}

/// Internal slots of a native function object before its captured
/// values: native id, realm. The captured values follow, then the slots of
/// the properties, `length` and `name` first.
const NATIVE_SLOTS: usize = 2;

impl Cx<'_> {
    /// A function object for `spec`, in the current realm.
    pub fn native_function(&mut self, spec: &'static NativeSpec) -> ObjRef {
        self.native_function_with(spec, spec.name, &[])
    }

    /// A function object for `spec` under another name and with captured
    /// values, which the function reads with `args.captured`.
    pub fn native_function_with(
        &mut self,
        spec: &'static NativeSpec,
        name: &str,
        captured: &[Value],
    ) -> ObjRef {
        let id = self.agent.native_id(spec);
        let realm = self.agent.realm;
        let captured = captured.get(..captured.len().min(64)).unwrap_or(captured);
        let count = captured.len();
        let shape = if count == 0 {
            self.realm().shapes.native
        } else {
            // The captured values are internal slots: the shape reserves
            // them, so that no property is ever given their place.
            let proto = self.intrinsic(Intrinsic::FunctionPrototype);
            let (length, name) = (self.agent.names.length, self.agent.names.name);
            let shapes = &mut self.agent.heap.shapes;
            let root = shapes.root(Value::object(proto), (NATIVE_SLOTS + count) as u8);
            let with_length = shapes.add(root, length, ATTR_CONFIGURABLE);
            shapes.add(with_length, name, ATTR_CONFIGURABLE)
        };
        let name = self.agent.heap.intern_str(name);
        let heap = &mut self.agent.heap;
        let function = heap.alloc_object(Kind::Native, shape, NATIVE_SLOTS + count + 2);
        heap.set_slot(function, 0, Value::raw(id));
        heap.set_slot(function, 1, Value::raw(realm));
        for (index, value) in captured.iter().enumerate() {
            heap.set_slot(function, NATIVE_SLOTS + index, *value);
        }
        heap.set_slot(
            function,
            NATIVE_SLOTS + count,
            Value::int(i32::from(spec.length)),
        );
        let name = heap.key_value(name);
        heap.set_slot(function, NATIVE_SLOTS + count + 1, name);
        function
    }

    /// What the slot of the `name` property of a native function holds
    /// (for `Function.prototype.toString`).
    pub(crate) fn native_name(&self, function: ObjRef) -> Value {
        let heap = &self.agent.heap;
        let shape = heap.objects[heap.idx(function)].shape;
        let reserved = usize::from(heap.shapes.get(shape).reserved);
        heap.slot(function, reserved + 1)
    }

    /// Captured value `index` of a native function made by
    /// [`Cx::native_function_with`], read from outside the function.
    pub(crate) fn native_captured(&self, function: ObjRef, index: usize) -> Value {
        let heap = &self.agent.heap;
        if heap.kind(function) != Kind::Native {
            return Value::UNDEFINED;
        }
        let shape = heap.objects[heap.idx(function)].shape;
        let reserved = usize::from(heap.shapes.get(shape).reserved);
        if NATIVE_SLOTS + index < reserved {
            heap.slot(function, NATIVE_SLOTS + index)
        } else {
            Value::UNDEFINED
        }
    }

    /// Defines each function of `specs` as a method of `target` (writable,
    /// configurable, not enumerable).
    pub fn define_functions(&mut self, target: ObjRef, specs: &'static [NativeSpec]) {
        // The function objects themselves are made when first read.
        for spec in specs {
            let function = self.lazy_native(spec);
            let key = self.key(spec.name);
            self.define_direct(target, key, function, ATTR_HIDDEN);
        }
    }

    /// Defines one function under an explicit key (a symbol, say); its
    /// `name` is the spec's.
    pub fn define_function(
        &mut self,
        target: ObjRef,
        key: PropKey,
        spec: &'static NativeSpec,
    ) -> ObjRef {
        let function = self.native_function(spec);
        self.define_direct(target, key, Value::object(function), ATTR_HIDDEN);
        function
    }

    /// Defines a data property with the given `ATTR_*` bits.
    pub fn define_value(&mut self, target: ObjRef, name: &str, value: Value, attrs: u8) {
        let key = self.key(name);
        self.define_direct(target, key, value, attrs);
    }

    /// Defines an accessor property (configurable, not enumerable) from a
    /// getter and an optional setter. The functions are named `get name`
    /// and `set name`.
    pub fn define_accessor(
        &mut self,
        target: ObjRef,
        key: PropKey,
        getter: Option<&'static NativeSpec>,
        setter: Option<&'static NativeSpec>,
    ) {
        let get = match getter {
            Some(spec) => {
                let name = format!("get {}", spec.name);
                Value::object(self.native_function_with(spec, &name, &[]))
            }
            None => Value::UNDEFINED,
        };
        let set = match setter {
            Some(spec) => {
                let name = format!("set {}", spec.name);
                Value::object(self.native_function_with(spec, &name, &[]))
            }
            None => Value::UNDEFINED,
        };
        self.define_accessor_direct(target, key, get, set, ATTR_CONFIGURABLE);
    }

    /// Makes a constructor for `spec` with `prototype` as its `prototype`
    /// property, and `prototype.constructor` pointing back.
    pub fn make_constructor(&mut self, spec: &'static NativeSpec, prototype: ObjRef) -> ObjRef {
        let constructor = self.native_function(spec);
        let key = PropKey::Key(self.agent.names.prototype);
        self.define_direct(constructor, key, Value::object(prototype), 0);
        let key = PropKey::Key(self.agent.names.constructor);
        self.define_direct(prototype, key, Value::object(constructor), ATTR_HIDDEN);
        constructor
    }

    /// The property key of an array index or of an integer too large to be
    /// one.
    pub fn index_key(&mut self, index: u64) -> PropKey {
        if index < u64::from(u32::MAX) {
            PropKey::Index(index as u32)
        } else {
            let text = index.to_string();
            PropKey::Key(self.agent.heap.intern_str(&text))
        }
    }

    // ----- calling -----

    /// Calls `callee` with `this` and `args` (7.3.13 Call).
    pub fn call(&mut self, callee: Value, this: Value, args: &[Value]) -> JsResult<Value> {
        self.call_or_construct(callee, this, args, None)
    }

    /// `new callee(...args)` with the given `new.target` (7.3.14
    /// Construct).
    pub fn construct(
        &mut self,
        callee: Value,
        args: &[Value],
        new_target: Value,
    ) -> JsResult<Value> {
        if !self.is_constructor(callee) {
            return Err(self.type_error("value is not a constructor"));
        }
        self.call_or_construct(callee, Value::UNDEFINED, args, Some(new_target))
    }

    fn call_or_construct(
        &mut self,
        callee: Value,
        this: Value,
        args: &[Value],
        new_target: Option<Value>,
    ) -> JsResult<Value> {
        self.enter()?;
        let saved_top = self.agent.top;
        let saved_realm = self.agent.realm;
        let abs = saved_top;
        let end = abs + 2 + args.len();
        let result = if !self.agent.ensure_regs(end + 1) {
            Err(self.stack_overflow())
        } else {
            let regs = &mut self.agent.regs;
            regs[abs] = callee;
            regs[abs + 1] = this;
            regs[abs + 2..end].copy_from_slice(args);
            self.agent.top = end;
            self.run_call(abs, args.len(), new_target)
        };
        self.agent.top = saved_top;
        self.agent.realm = saved_realm;
        self.leave();
        result
    }

    /// Calls the function set up at `abs` in the register file and runs it
    /// to completion.
    fn run_call(&mut self, abs: usize, argc: usize, new_target: Option<Value>) -> JsResult<Value> {
        self.agent.budget -= 1;
        if self.agent.budget <= 0 || self.agent.heap.gc_pending {
            self.safepoint()?;
        }
        let depth = self.agent.frames.len();
        let pushed = self.invoke_at(abs, argc, new_target)?;
        if pushed {
            if let Some(frame) = self.agent.frames.last_mut() {
                frame.flags |= FRAME_ENTRY;
            }
            let result = self.run();
            // Whatever happened, the frames of this call are gone.
            self.agent.frames.truncate(depth);
            return result;
        }
        Ok(self.agent.regs[abs])
    }

    /// 7.3.21 CreateListFromArrayLike.
    pub fn list_from_array_like(&mut self, value: Value) -> JsResult<Vec<Value>> {
        let Some(object) = value.as_object() else {
            return Err(self.type_error("CreateListFromArrayLike called on non-object"));
        };
        let length = self.length_of(object)?;
        if length > 1 << 22 {
            return Err(self.range_error("Too many arguments"));
        }
        let mut list = Vec::with_capacity((length as usize).min(64));
        for index in 0..length {
            self.tick()?;
            let element = self.get(object, PropKey::Index(index as u32), value)?;
            // Later elements may come from getters that run script.
            self.root(element);
            if list.len() * std::mem::size_of::<Value>() > self.agent.limits.heap_bytes
                || list.try_reserve(1).is_err()
            {
                return Err(self.terminate(crate::Termination::OutOfMemory));
            }
            list.push(element);
        }
        Ok(list)
    }

    /// The `%ThrowTypeError%` function of the current realm.
    pub(crate) fn throw_type_error_function(&mut self) -> ObjRef {
        self.intrinsic(Intrinsic::ThrowTypeError)
    }
}
