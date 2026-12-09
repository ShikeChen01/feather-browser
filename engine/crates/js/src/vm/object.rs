//! Objects: creation and the internal methods (10.1 and the exotic objects
//! of 10.4), over the heap's records.
//!
//! Where a property lives:
//!
//! * string and symbol keys: in the shape (slot and attributes) and the
//!   slot block; an accessor's slot holds a `Pair` record;
//! * array indices: in the dense element block while every element is a
//!   plain data property (holes are the hole marker), else in a sparse
//!   table with attributes;
//! * `length` of an array: not stored; it is the element count (or the
//!   sparse table's `length`), and `F_K1` says it is not writable;
//! * `length`, `name`, `prototype` of a closure: made on first touch
//!   (`F_LAZY`), since most functions are only ever called;
//! * a mapped `arguments` element holds a marker naming the environment
//!   slot of its parameter.

use super::{Cx, Intrinsic, JsResult};
use crate::bytecode::CodeFlags;
use crate::heap::shape::{
    ATTR_ACCESSOR, ATTR_CONFIGURABLE, ATTR_DEFAULT, ATTR_ENUMERABLE, ATTR_HIDDEN, ATTR_WRITABLE,
};
use crate::heap::{F_K1, F_K2, F_LAZY, F_NONEXT, F_SPARSE, Heap, Kind, PropKey, SparseProp};
use crate::value::{ObjRef, StrRef, Value};

/// An own property as it is.
#[derive(Clone, Copy, Debug)]
pub enum Prop {
    Data { value: Value, attrs: u8 },
    Accessor { get: Value, set: Value, attrs: u8 },
}

impl Prop {
    #[inline]
    pub fn attrs(&self) -> u8 {
        match *self {
            Prop::Data { attrs, .. } | Prop::Accessor { attrs, .. } => attrs,
        }
    }

    #[inline]
    pub fn enumerable(&self) -> bool {
        self.attrs() & ATTR_ENUMERABLE != 0
    }

    #[inline]
    pub fn configurable(&self) -> bool {
        self.attrs() & ATTR_CONFIGURABLE != 0
    }
}

/// A property descriptor (6.2.6): any subset of the fields.
#[derive(Clone, Copy, Default, Debug)]
pub struct Descriptor {
    pub value: Option<Value>,
    pub get: Option<Value>,
    pub set: Option<Value>,
    pub writable: Option<bool>,
    pub enumerable: Option<bool>,
    pub configurable: Option<bool>,
}

impl Descriptor {
    /// A complete data descriptor with the given `ATTR_*` bits.
    pub fn data(value: Value, attrs: u8) -> Descriptor {
        Descriptor {
            value: Some(value),
            get: None,
            set: None,
            writable: Some(attrs & ATTR_WRITABLE != 0),
            enumerable: Some(attrs & ATTR_ENUMERABLE != 0),
            configurable: Some(attrs & ATTR_CONFIGURABLE != 0),
        }
    }

    /// Only a value: what an assignment defines.
    pub fn value_only(value: Value) -> Descriptor {
        Descriptor {
            value: Some(value),
            ..Descriptor::default()
        }
    }

    pub fn is_accessor(&self) -> bool {
        self.get.is_some() || self.set.is_some()
    }

    pub fn is_data(&self) -> bool {
        self.value.is_some() || self.writable.is_some()
    }
}

/// Elements further than this beyond the end of a dense block go to the
/// sparse table instead of being reached with holes.
const DENSE_GAP: u64 = 4096;

/// The kind of lazy marker that stands for `caller` of a sloppy function.
const LAZY_CALLER: u32 = 2;

impl Heap {
    /// `length` of the array record at `i`.
    #[inline]
    pub(crate) fn array_len(&self, i: usize) -> u32 {
        match self.sparse_of(i) {
            Some(table) => table.length,
            None => self.dense_len(i),
        }
    }

    /// The stored element `index` of the record at `i` with its
    /// attributes: possibly a `Pair` (accessor) or a mapped marker.
    pub(crate) fn element_raw(&self, i: usize, index: u32) -> Option<(Value, u8)> {
        if self.objects[i].has(F_SPARSE) {
            self.sparse_of(i)
                .and_then(|t| t.map.get(&index))
                .map(|p| (p.value, p.attrs))
        } else {
            let value = self.dense_get(i, index);
            if value.is_hole() {
                None
            } else {
                Some((value, ATTR_DEFAULT))
            }
        }
    }

    /// Stores element `index` of the record at `i`.
    pub(crate) fn element_store(&mut self, i: usize, index: u32, value: Value, attrs: u8) {
        if i == 0 {
            return;
        }
        if !self.objects[i].has(F_SPARSE) {
            if attrs == ATTR_DEFAULT {
                let len = u64::from(self.dense_len(i));
                let wanted = u64::from(index) + 1;
                if (wanted <= len
                    || (wanted <= len + DENSE_GAP
                        && Heap::dense_growth_ok(self.dense_capacity(i), wanted)))
                    && self.dense_set(i, index, value)
                {
                    return;
                }
            }
            self.make_sparse(i);
        }
        let is_array = self.objects[i].kind() == Kind::Array;
        let mut added = false;
        if let Some(table) = self.sparse_of_mut(i) {
            added = table
                .map
                .insert(index, SparseProp { value, attrs })
                .is_none();
            if is_array && index >= table.length {
                table.length = index + 1;
            }
        }
        if added {
            self.charge_sparse_entry();
        }
    }

    /// Removes element `index` of the record at `i`.
    pub(crate) fn element_remove(&mut self, i: usize, index: u32) {
        if self.objects[i].has(F_SPARSE) {
            if let Some(table) = self.sparse_of_mut(i) {
                table.map.remove(&index);
            }
        } else if index < self.dense_len(i) {
            self.dense_set(i, index, Value::HOLE);
        }
    }
}

impl Cx<'_> {
    // ----- creation -----

    /// A new object of `kind` with the prototype `proto` (an object or
    /// null) and `reserved` internal slots.
    pub(crate) fn new_object_of(&mut self, kind: Kind, proto: Value, reserved: usize) -> ObjRef {
        let heap = &mut self.agent.heap;
        let shape = heap.shapes.root(proto, reserved as u8);
        let object = heap.alloc_object(kind, shape, reserved);
        if kind == Kind::Error && object.index != 0 {
            self.capture_stack(object);
        }
        object
    }

    /// Records where the script is, for the `stack` of a new error: the
    /// innermost frames, at most `STACK_FRAMES`.
    fn capture_stack(&mut self, error: ObjRef) {
        const STACK_FRAMES: usize = 10;
        let a = &mut *self.agent;
        if a.frames.is_empty() {
            return;
        }
        let frames: Box<[crate::heap::StackFrame]> = a
            .frames
            .iter()
            .rev()
            .take(STACK_FRAMES)
            .map(|f| crate::heap::StackFrame {
                script: f.script,
                func: f.func,
                pc: f.pc,
            })
            .collect();
        let bytes = crate::heap::stack_bytes(frames.len());
        if !a.heap.reserve_outside(bytes) {
            return;
        }
        a.heap.stack_bytes += bytes;
        a.heap.retrace(error.index as usize);
        if let Some(old) = a.heap.error_stacks.insert(error.index, frames) {
            a.heap.stack_bytes = a
                .heap
                .stack_bytes
                .saturating_sub(crate::heap::stack_bytes(old.len()));
        }
    }

    /// The text of an error's recorded stack, V8's way: a line
    /// `    at name (file:line:column)` per frame.
    pub(crate) fn stack_text(&self, error: ObjRef) -> String {
        let mut text = String::new();
        let Some(frames) = self.agent.heap.error_stacks.get(&error.index) else {
            return text;
        };
        for frame in frames.iter() {
            let Some(Some(linked)) = self.agent.scripts.get(frame.script as usize) else {
                continue;
            };
            let code = &linked.code;
            let file = code.file_name().unwrap_or("<anonymous>");
            let name = match code.head(frame.func) {
                Some(head) if frame.func != 0 && head.name != u32::MAX => {
                    String::from_utf8_lossy(code.name(head.name)).into_owned()
                }
                _ => String::new(),
            };
            let offset = code
                .function_if_compiled(frame.func)
                .and_then(|f| f.source_offset(frame.pc.saturating_sub(1)));
            let place = match offset {
                Some(offset) => {
                    let (line, column) = code.line_and_column(offset);
                    format!("{file}:{line}:{column}")
                }
                None => file.to_string(),
            };
            text.push_str("
    at ");
            if name.is_empty() {
                text.push_str(&place);
            } else {
                text.push_str(&name);
                text.push_str(" (");
                text.push_str(&place);
                text.push(')');
            }
        }
        text
    }

    /// `{}`.
    #[inline]
    pub fn new_object(&mut self) -> ObjRef {
        let shape = self.realm().shapes.object;
        self.agent.heap.alloc_object(Kind::Ordinary, shape, 0)
    }

    /// An ordinary object with the given prototype (an object or null).
    pub fn new_object_with_proto(&mut self, proto: Value) -> ObjRef {
        self.new_object_of(Kind::Ordinary, proto, 0)
    }

    /// An empty array with room for `capacity` elements.
    pub fn new_array(&mut self, capacity: usize) -> ObjRef {
        let mut shape = self.realm().shapes.array;
        if shape == 0 {
            let proto = self.intrinsic(Intrinsic::ArrayPrototype);
            shape = self.agent.heap.shapes.root(Value::object(proto), 0);
            let realm = self.agent.realm as usize;
            self.agent.realms[realm].shapes.array = shape;
        }
        let heap = &mut self.agent.heap;
        let array = heap.alloc_object(Kind::Array, shape, 0);
        if capacity > 0 {
            let i = heap.idx(array);
            heap.dense_reserve(i, capacity.min(1 << 16) as u32);
        }
        array
    }

    /// An array of the given values.
    pub fn array_from(&mut self, values: &[Value]) -> ObjRef {
        let array = self.new_array(0);
        let heap = &mut self.agent.heap;
        let i = heap.idx(array);
        if !values.is_empty() && heap.dense_set_len(i, values.len() as u32) {
            heap.dense_mut(i).copy_from_slice(values);
        }
        array
    }

    /// A list for the engine's own use (never visible to script).
    pub(crate) fn new_list(&mut self, values: &[Value]) -> ObjRef {
        let list = self.new_object_of(Kind::List, Value::NULL, 0);
        let heap = &mut self.agent.heap;
        let i = heap.idx(list);
        if !values.is_empty() && heap.dense_set_len(i, values.len() as u32) {
            heap.dense_mut(i).copy_from_slice(values);
        }
        list
    }

    /// Appends `value` to a list made by [`Cx::new_list`].
    pub(crate) fn list_push_value(&mut self, list: Value, value: Value) -> JsResult<()> {
        let Some(l) = list.as_object() else {
            return Ok(());
        };
        let heap = &mut self.agent.heap;
        let i = heap.idx(l);
        let length = heap.dense_len(i);
        if length == u32::MAX || !heap.dense_set(i, length, value) {
            return Err(self.terminate(crate::vm::Termination::OutOfMemory));
        }
        Ok(())
    }

    pub(crate) fn list_values(&self, list: Value) -> Vec<Value> {
        match list.as_object() {
            Some(l) => {
                let heap = &self.agent.heap;
                heap.dense(heap.idx(l)).to_vec()
            }
            None => Vec::new(),
        }
    }

    fn new_pair(&mut self, get: Value, set: Value) -> ObjRef {
        let pair = self.new_object_of(Kind::Pair, Value::NULL, 2);
        let heap = &mut self.agent.heap;
        heap.set_slot(pair, 0, get);
        heap.set_slot(pair, 1, set);
        pair
    }

    /// A string value.
    pub fn string(&mut self, text: &str) -> Value {
        if text.is_empty() {
            return self.agent.heap.key_value(self.agent.names.empty);
        }
        Value::string(self.agent.heap.alloc_str(text))
    }

    /// A string value from UTF-16 code units.
    pub fn string_from_units(&mut self, units: &[u16]) -> Value {
        if units.is_empty() {
            return self.agent.heap.key_value(self.agent.names.empty);
        }
        Value::string(self.agent.heap.alloc_utf16(units))
    }

    /// The text of a string, lone surrogates replaced.
    pub fn string_lossy(&mut self, s: StrRef) -> String {
        self.agent.heap.str_lossy(s)
    }

    /// The code units of a string.
    pub fn string_units(&mut self, s: StrRef) -> Vec<u16> {
        self.agent.heap.str_units(s)
    }

    /// The property key for a name.
    pub fn key(&mut self, name: &str) -> PropKey {
        match crate::heap::string::parse_array_index(name.as_bytes()) {
            Some(index) => PropKey::Index(index),
            None => PropKey::Key(self.agent.heap.intern_str(name)),
        }
    }

    /// The value (string, symbol or number) of a property key.
    pub fn key_value(&mut self, key: PropKey) -> Value {
        match key {
            PropKey::Index(index) => Value::from_u32(index),
            PropKey::Key(k) => self.agent.heap.key_value(k),
        }
    }

    /// The string form of a property key that is not a symbol.
    pub(crate) fn key_string(&mut self, key: PropKey) -> Value {
        match key {
            PropKey::Index(index) => {
                let text = index.to_string();
                self.string(&text)
            }
            PropKey::Key(k) => self.agent.heap.key_value(k),
        }
    }

    // ----- lazily made properties -----

    /// Gives a closure its `length`, `name` and `prototype`.
    #[cold]
    pub(crate) fn materialize(&mut self, function: ObjRef) {
        let heap = &mut self.agent.heap;
        let i = heap.idx(function);
        if !heap.objects[i].has(F_LAZY) {
            return;
        }
        heap.objects[i].clear_flag(F_LAZY);
        let Some((script, func)) = heap.slot(function, 0).as_code() else {
            return;
        };
        let Some(Some(linked)) = self.agent.scripts.get(script as usize) else {
            return;
        };
        let Some(code) = linked.code.head(func) else {
            return;
        };
        let (length, flags, name) = (code.length, code.flags, code.name);
        let name_key = match linked.keys.get(name as usize) {
            Some(&key) => key,
            None => self.agent.names.empty,
        };
        let realm = linked.realm;
        let names = &self.agent.names;
        let (length_key, name_prop, prototype_key, constructor_key) =
            (names.length, names.name, names.prototype, names.constructor);
        let (arguments_key, caller_key) = (names.arguments, names.caller);
        let heap = &mut self.agent.heap;
        heap.add_property(i, length_key, ATTR_CONFIGURABLE, Value::from_u32(length));
        let name_value = heap.key_value(name_key);
        heap.add_property(i, name_prop, ATTR_CONFIGURABLE, name_value);
        if flags.has(CodeFlags::CONSTRUCTOR) && !flags.has(CodeFlags::STRICT) {
            // The legacy own properties of sloppy functions, which 17.1
            // (forbidden extensions) allows for these and only these. Old
            // code reads them. `caller` is worked out when read
            // (`function_caller`); `arguments` never says anything.
            heap.add_property(i, arguments_key, 0, Value::NULL);
            heap.add_property(i, caller_key, 0, Value::lazy(LAZY_CALLER << 30));
        }
        if flags.has(CodeFlags::CONSTRUCTOR) {
            let object_proto =
                self.agent.realms[realm as usize].intrinsics[Intrinsic::ObjectPrototype as usize];
            let heap = &mut self.agent.heap;
            let shape = heap.shapes.root(object_proto, 0);
            let proto = heap.alloc_object(Kind::Ordinary, shape, 0);
            let pi = heap.idx(proto);
            heap.add_property(pi, constructor_key, ATTR_HIDDEN, Value::object(function));
            heap.add_property(i, prototype_key, ATTR_WRITABLE, Value::object(proto));
        } else if flags.has(CodeFlags::GENERATOR) {
            let which = if flags.has(CodeFlags::ASYNC) {
                Intrinsic::AsyncGeneratorPrototype
            } else {
                Intrinsic::GeneratorPrototype
            };
            let gen_proto = Value::object(self.intrinsic_in(realm, which));
            let heap = &mut self.agent.heap;
            let shape = heap.shapes.root(gen_proto, 0);
            let proto = heap.alloc_object(Kind::Ordinary, shape, 0);
            heap.add_property(i, prototype_key, ATTR_WRITABLE, Value::object(proto));
        }
    }

    // ----- [[GetOwnProperty]] -----

    fn mapped_value(&self, i: usize, stored: Value) -> Value {
        match stored.as_mapped() {
            Some(slot) => {
                let heap = &self.agent.heap;
                match heap.slots.get(heap.objects[i].slots, 0).as_object() {
                    Some(env) => heap.slot(env, slot as usize + 1),
                    None => Value::UNDEFINED,
                }
            }
            None => stored,
        }
    }

    fn pair_prop(&self, pair: Value, attrs: u8) -> Prop {
        let heap = &self.agent.heap;
        match pair.as_object() {
            Some(p) => Prop::Accessor {
                get: heap.slot(p, 0),
                set: heap.slot(p, 1),
                attrs: attrs & (ATTR_ENUMERABLE | ATTR_CONFIGURABLE),
            },
            None => Prop::Data {
                value: Value::UNDEFINED,
                attrs,
            },
        }
    }

    /// The own property `key` of `o`, if it has one (`o.[[GetOwnProperty]](key)`).
    pub fn get_own_property(&mut self, o: ObjRef, key: PropKey) -> JsResult<Option<Prop>> {
        if self.agent.heap.kind(o) == Kind::Proxy {
            return self.proxy_get_own_property(o, key);
        }
        Ok(self.get_own_property_ordinary(o, key))
    }

    /// Own property lookup for non-Proxy objects. Runs no script.
    pub(crate) fn get_own_property_ordinary(&mut self, o: ObjRef, key: PropKey) -> Option<Prop> {
        let heap = &self.agent.heap;
        let i = heap.idx(o);
        let rec = heap.objects[i];
        if rec.kind() == Kind::TypedArray
            && let Some(index) = self.numeric_key(key)
        {
            return self.ta_get_own(o, index);
        }
        let heap = &self.agent.heap;
        match key {
            PropKey::Index(index) => {
                if rec.kind() == Kind::StringObj
                    && let Some(s) = heap.slots.get(rec.slots, 0).as_string()
                    && index < heap.str_len(s)
                {
                    let value = self.string_char(s, index);
                    return Some(Prop::Data {
                        value,
                        attrs: ATTR_ENUMERABLE,
                    });
                }
                let (stored, attrs) = heap.element_raw(i, index)?;
                if attrs & ATTR_ACCESSOR != 0 {
                    return Some(self.pair_prop(stored, attrs));
                }
                Some(Prop::Data {
                    value: self.mapped_value(i, stored),
                    attrs,
                })
            }
            PropKey::Key(k) => {
                if rec.has(F_LAZY) {
                    self.materialize(o);
                }
                let heap = &self.agent.heap;
                if rec.kind() == Kind::Array && k == self.agent.names.length {
                    return Some(Prop::Data {
                        value: Value::from_u32(heap.array_len(i)),
                        attrs: if rec.has(F_K1) { 0 } else { ATTR_WRITABLE },
                    });
                }
                let (slot, attrs) = heap.lookup(i, k)?;
                let stored = heap.slots.get(heap.objects[i].slots, slot as usize);
                if attrs & ATTR_ACCESSOR != 0 {
                    return Some(self.pair_prop(stored, attrs));
                }
                let value = if stored.is_internal() {
                    self.resolve_lazy(i, slot, stored)
                } else {
                    stored
                };
                Some(Prop::Data { value, attrs })
            }
        }
    }

    /// A property whose value is made when first read: an intrinsic or a
    /// built-in function (`Cx::lazy_intrinsic`, `Cx::lazy_native`).
    #[cold]
    fn resolve_lazy(&mut self, i: usize, slot: u32, stored: Value) -> Value {
        let Some(packed) = stored.as_lazy() else {
            return Value::UNDEFINED;
        };
        if packed >> 30 == LAZY_CALLER {
            return self.function_caller(i);
        }
        let realm = (packed >> 18) & 0xFFF;
        let id = packed & 0x3_FFFF;
        let value = if packed >> 30 == 0 {
            match super::Intrinsic::ALL.get(id as usize) {
                Some(&id) => Value::object(self.intrinsic_in(realm, id)),
                None => Value::UNDEFINED,
            }
        } else {
            match self.agent.natives.get(id as usize).copied() {
                Some(spec) => {
                    let saved = self.agent.realm;
                    self.agent.realm = realm;
                    let function = self.native_function(spec);
                    self.agent.realm = saved;
                    Value::object(function)
                }
                None => Value::UNDEFINED,
            }
        };
        // Making the value allocates but cannot remove the property.
        self.agent.heap.set_slot_at(i, slot as usize, value);
        value
    }

    /// `f.caller` of a sloppy function: the function that called it, when
    /// `f` is running and was called by a sloppy function from script;
    /// otherwise null. 17.1 forbids showing a strict function here.
    fn function_caller(&self, i: usize) -> Value {
        let agent = &*self.agent;
        let heap = &agent.heap;
        let is_it = |callee: Value| callee.as_object().is_some_and(|o| heap.idx(o) == i);
        let Some(at) = agent.frames.iter().rposition(|f| is_it(f.callee)) else {
            return Value::NULL;
        };
        let frame = &agent.frames[at];
        if at == 0 || frame.flags & super::FRAME_ENTRY != 0 {
            // Called by the host or by a built-in function.
            return Value::NULL;
        }
        let caller = agent.frames[at - 1].callee;
        let Some(function) = caller.as_object() else {
            return Value::NULL;
        };
        if heap.kind(function) != Kind::Closure {
            return Value::NULL;
        }
        let sloppy = heap
            .slot(function, 0)
            .as_code()
            .and_then(|(script, func)| {
                let linked = agent.scripts.get(script as usize)?.as_ref()?;
                let code = linked.code.head(func)?;
                Some(code.flags.has(CodeFlags::CONSTRUCTOR) && !code.flags.has(CodeFlags::STRICT))
            })
            .unwrap_or(false);
        if sloppy { caller } else { Value::NULL }
    }

    /// The marker for an intrinsic of the current realm that is made when
    /// the property holding it is first read.
    pub(crate) fn lazy_intrinsic(&mut self, id: super::Intrinsic) -> Value {
        let realm = self.agent.realm;
        if realm > 0xFFF {
            return Value::object(self.intrinsic(id));
        }
        Value::lazy(realm << 18 | id as u32)
    }

    /// The marker for a built-in function of the current realm that is
    /// made when the property holding it is first read.
    pub(crate) fn lazy_native(&mut self, spec: &'static super::native::NativeSpec) -> Value {
        let realm = self.agent.realm;
        let id = self.agent.native_id(spec);
        if realm > 0xFFF || id > 0x3_FFFF {
            return Value::object(self.native_function(spec));
        }
        Value::lazy(1 << 30 | realm << 18 | id)
    }

    /// One code unit of a string, as a string.
    pub(crate) fn string_char(&mut self, s: StrRef, index: u32) -> Value {
        let heap = &mut self.agent.heap;
        let si = heap.str_ref_ok(s);
        let unit = heap.strings.flat(si).at(index as usize).unwrap_or(0);
        if unit < 256 {
            let single = heap.strings.single(unit as u8);
            Value::string(heap.strings.atom_ref(single))
        } else {
            Value::string(heap.alloc_utf16(&[unit]))
        }
    }

    // ----- [[Get]], [[Set]], [[HasProperty]] -----

    /// `o.[[Get]](key, receiver)`.
    pub fn get(&mut self, o: ObjRef, key: PropKey, receiver: Value) -> JsResult<Value> {
        let mut current = o;
        loop {
            match self.agent.heap.kind(current) {
                Kind::Proxy => return self.proxy_get(current, key, receiver),
                Kind::TypedArray => {
                    if let Some(index) = self.numeric_key(key) {
                        return Ok(self.ta_get_numeric(current, index));
                    }
                }
                _ => {}
            }
            match self.get_own_property_ordinary(current, key) {
                Some(Prop::Data { value, .. }) => return Ok(value),
                Some(Prop::Accessor { get, .. }) => {
                    if get.is_undefined() {
                        return Ok(Value::UNDEFINED);
                    }
                    return self.call(get, receiver, &[]);
                }
                None => {}
            }
            let heap = &self.agent.heap;
            match heap.prototype(heap.idx(current)).as_object() {
                Some(proto) => current = proto,
                None => return Ok(Value::UNDEFINED),
            }
        }
    }

    /// `Get(o, key)` with the object itself as receiver.
    #[inline]
    pub fn get_of(&mut self, o: ObjRef, key: PropKey) -> JsResult<Value> {
        self.get(o, key, Value::object(o))
    }

    /// `Get(o, name)` for a name given as text.
    pub fn get_named(&mut self, o: ObjRef, name: &str) -> JsResult<Value> {
        let key = self.key(name);
        self.get(o, key, Value::object(o))
    }

    /// `o.[[Set]](key, value, receiver)`. False: the assignment was
    /// refused (a TypeError in strict code).
    pub fn set(
        &mut self,
        o: ObjRef,
        key: PropKey,
        value: Value,
        receiver: Value,
    ) -> JsResult<bool> {
        let mut current = o;
        loop {
            match self.agent.heap.kind(current) {
                Kind::Proxy => return self.proxy_set(current, key, value, receiver),
                Kind::TypedArray => {
                    if let Some(index) = self.numeric_key(key) {
                        // 10.4.5.5 [[Set]].
                        if receiver.as_object() == Some(current) {
                            self.ta_set_numeric(current, index, value)?;
                            return Ok(true);
                        }
                        if !self.ta_valid_index(current, index) {
                            return Ok(true);
                        }
                        break;
                    }
                }
                _ => {}
            }
            match self.get_own_property_ordinary(current, key) {
                Some(Prop::Data { attrs, .. }) => {
                    if attrs & ATTR_WRITABLE == 0 {
                        return Ok(false);
                    }
                    break;
                }
                Some(Prop::Accessor { set, .. }) => {
                    if set.is_undefined() {
                        return Ok(false);
                    }
                    self.call(set, receiver, &[value])?;
                    return Ok(true);
                }
                None => {}
            }
            let heap = &self.agent.heap;
            match heap.prototype(heap.idx(current)).as_object() {
                Some(proto) => current = proto,
                None => break,
            }
        }
        let Some(target) = receiver.as_object() else {
            return Ok(false);
        };
        if self.agent.heap.kind(target) == Kind::Proxy {
            let mark = self.roots_mark();
            self.root(receiver);
            self.root(value);
            let kv = self.key_value(key);
            self.root(kv);
            let res = match self.get_own_property(target, key) {
                Ok(Some(Prop::Accessor { .. })) => Ok(false),
                Ok(Some(Prop::Data { attrs, .. })) => {
                    if attrs & ATTR_WRITABLE == 0 {
                        Ok(false)
                    } else {
                        self.define_own_property(target, key, &Descriptor::value_only(value))
                    }
                }
                Ok(None) => {
                    self.define_own_property(target, key, &Descriptor::data(value, ATTR_DEFAULT))
                }
                Err(e) => Err(e),
            };
            self.reset_roots(mark);
            return res;
        }
        match self.get_own_property_ordinary(target, key) {
            Some(Prop::Accessor { .. }) => Ok(false),
            Some(Prop::Data { attrs, .. }) => {
                if attrs & ATTR_WRITABLE == 0 {
                    return Ok(false);
                }
                self.define_own_property(target, key, &Descriptor::value_only(value))
            }
            None => self.define_own_property(target, key, &Descriptor::data(value, ATTR_DEFAULT)),
        }
    }

    /// `Set(o, key, value, true)`: a refused assignment throws.
    pub fn set_or_throw(&mut self, o: ObjRef, key: PropKey, value: Value) -> JsResult<()> {
        if self.set(o, key, value, Value::object(o))? {
            Ok(())
        } else {
            Err(self.cannot_assign(key))
        }
    }

    #[cold]
    pub(crate) fn cannot_assign(&mut self, key: PropKey) -> super::Thrown {
        let name = self.key_display(key);
        self.type_error(&format!("Cannot assign to read only property '{name}'"))
    }

    /// A key as text for an error message.
    pub(crate) fn key_display(&mut self, key: PropKey) -> String {
        match key {
            PropKey::Index(index) => index.to_string(),
            PropKey::Key(k) if k.is_symbol() => "Symbol()".to_string(),
            PropKey::Key(k) => {
                let heap = &mut self.agent.heap;
                let s = heap.strings.atom_ref(k.index());
                let mut text = heap.str_lossy(s);
                if text.len() > 60 {
                    let mut cut = 60;
                    while !text.is_char_boundary(cut) {
                        cut -= 1;
                    }
                    text.truncate(cut);
                }
                text
            }
        }
    }

    /// `o.[[HasProperty]](key)`.
    pub fn has_property(&mut self, o: ObjRef, key: PropKey) -> JsResult<bool> {
        let mut current = o;
        loop {
            match self.agent.heap.kind(current) {
                Kind::Proxy => return self.proxy_has(current, key),
                Kind::TypedArray => {
                    if let Some(index) = self.numeric_key(key) {
                        return Ok(self.ta_valid_index(current, index));
                    }
                }
                _ => {}
            }
            if self.get_own_property_ordinary(current, key).is_some() {
                return Ok(true);
            }
            let heap = &self.agent.heap;
            match heap.prototype(heap.idx(current)).as_object() {
                Some(proto) => current = proto,
                None => return Ok(false),
            }
        }
    }

    pub fn has_own_property(&mut self, o: ObjRef, key: PropKey) -> JsResult<bool> {
        Ok(self.get_own_property(o, key)?.is_some())
    }

    // ----- [[DefineOwnProperty]] -----

    /// 10.1.6.3 ValidateAndApplyPropertyDescriptor: the property as it
    /// would be after the definition, or `None` if it is refused.
    pub(crate) fn validate(
        &mut self,
        current: Option<Prop>,
        desc: &Descriptor,
        extensible: bool,
    ) -> Option<Prop> {
        let both = ATTR_ENUMERABLE | ATTR_CONFIGURABLE;
        let flag = |on: bool, bit: u8| if on { bit } else { 0 };
        let Some(current) = current else {
            if !extensible {
                return None;
            }
            let attrs = flag(desc.enumerable == Some(true), ATTR_ENUMERABLE)
                | flag(desc.configurable == Some(true), ATTR_CONFIGURABLE);
            return Some(if desc.is_accessor() {
                Prop::Accessor {
                    get: desc.get.unwrap_or(Value::UNDEFINED),
                    set: desc.set.unwrap_or(Value::UNDEFINED),
                    attrs,
                }
            } else {
                Prop::Data {
                    value: desc.value.unwrap_or(Value::UNDEFINED),
                    attrs: attrs | flag(desc.writable == Some(true), ATTR_WRITABLE),
                }
            });
        };
        let old = current.attrs();
        if old & ATTR_CONFIGURABLE == 0 {
            if desc.configurable == Some(true) {
                return None;
            }
            if let Some(e) = desc.enumerable
                && e != (old & ATTR_ENUMERABLE != 0)
            {
                return None;
            }
            match current {
                Prop::Accessor { get, set, .. } => {
                    if desc.is_data() {
                        return None;
                    }
                    if let Some(g) = desc.get
                        && !self.same_value(g, get)
                    {
                        return None;
                    }
                    if let Some(s) = desc.set
                        && !self.same_value(s, set)
                    {
                        return None;
                    }
                }
                Prop::Data { value, attrs } => {
                    if desc.is_accessor() {
                        return None;
                    }
                    if attrs & ATTR_WRITABLE == 0 {
                        if desc.writable == Some(true) {
                            return None;
                        }
                        if let Some(v) = desc.value
                            && !self.same_value(v, value)
                        {
                            return None;
                        }
                    }
                }
            }
        }
        let mut attrs = old & both;
        if let Some(e) = desc.enumerable {
            attrs = attrs & !ATTR_ENUMERABLE | flag(e, ATTR_ENUMERABLE);
        }
        if let Some(c) = desc.configurable {
            attrs = attrs & !ATTR_CONFIGURABLE | flag(c, ATTR_CONFIGURABLE);
        }
        Some(match current {
            Prop::Data { value, attrs: was } => {
                if desc.is_accessor() {
                    Prop::Accessor {
                        get: desc.get.unwrap_or(Value::UNDEFINED),
                        set: desc.set.unwrap_or(Value::UNDEFINED),
                        attrs,
                    }
                } else {
                    let writable = desc.writable.unwrap_or(was & ATTR_WRITABLE != 0);
                    Prop::Data {
                        value: desc.value.unwrap_or(value),
                        attrs: attrs | flag(writable, ATTR_WRITABLE),
                    }
                }
            }
            Prop::Accessor { get, set, .. } => {
                if desc.is_data() {
                    Prop::Data {
                        value: desc.value.unwrap_or(Value::UNDEFINED),
                        attrs: attrs | flag(desc.writable == Some(true), ATTR_WRITABLE),
                    }
                } else {
                    Prop::Accessor {
                        get: desc.get.unwrap_or(get),
                        set: desc.set.unwrap_or(set),
                        attrs,
                    }
                }
            }
        })
    }

    fn store_prop(&mut self, o: ObjRef, key: PropKey, prop: Prop) {
        let (value, attrs) = match prop {
            Prop::Data { value, attrs } => (value, attrs),
            Prop::Accessor { get, set, attrs } => (
                Value::object(self.new_pair(get, set)),
                attrs | ATTR_ACCESSOR,
            ),
        };
        let heap = &mut self.agent.heap;
        let i = heap.idx(o);
        match key {
            PropKey::Key(k) => match heap.lookup(i, k) {
                Some((_, old)) => {
                    if old != attrs {
                        heap.set_property_attrs(i, k, attrs);
                    }
                    if let Some((slot, _)) = heap.lookup(i, k) {
                        heap.set_slot_at(i, slot as usize, value);
                    }
                }
                None => heap.add_property(i, k, attrs, value),
            },
            PropKey::Index(index) => heap.element_store(i, index, value, attrs),
        }
    }

    /// `o.[[DefineOwnProperty]](key, desc)`. False: refused.
    pub fn define_own_property(
        &mut self,
        o: ObjRef,
        key: PropKey,
        desc: &Descriptor,
    ) -> JsResult<bool> {
        let heap = &self.agent.heap;
        let i = heap.idx(o);
        let rec = heap.objects[i];
        let kind = rec.kind();
        if kind == Kind::Proxy {
            return self.proxy_define_own_property(o, key, desc);
        }
        if kind == Kind::TypedArray
            && let Some(index) = self.numeric_key(key)
        {
            return self.ta_define(o, index, desc);
        }
        let heap = &self.agent.heap;
        let mut mapped = None;
        match (kind, key) {
            (Kind::Array, PropKey::Key(k)) if k == self.agent.names.length => {
                return self.array_set_length(o, desc);
            }
            (Kind::Array, PropKey::Index(index)) => {
                if index >= heap.array_len(i) && rec.has(F_K1) {
                    return Ok(false);
                }
            }
            (Kind::Arguments, PropKey::Index(index)) => {
                mapped = heap
                    .element_raw(i, index)
                    .and_then(|(stored, _)| stored.as_mapped());
            }
            _ => {}
        }
        let current = self.get_own_property_ordinary(o, key);
        let extensible = !self.agent.heap.rec(o).has(F_NONEXT);
        let Some(new) = self.validate(current, desc, extensible) else {
            return Ok(false);
        };
        if kind == Kind::StringObj
            && let PropKey::Index(_) = key
            && let Some(Prop::Data { attrs, .. }) = current
            && attrs == ATTR_ENUMERABLE
            && self.string_index_is_own(o, key)
        {
            // A character of the string: nothing can have changed.
            return Ok(true);
        }
        let new = match (mapped, new) {
            // 10.4.4.2 step 7.b: the value goes to the parameter, and the
            // element stays mapped while it is writable. (A definition
            // that gives a value and makes the element read-only still
            // sets the parameter, once.)
            (Some(slot), Prop::Data { value, attrs }) => {
                let heap = &mut self.agent.heap;
                if let Some(env) = heap.slot(o, 0).as_object() {
                    heap.set_slot(env, slot as usize + 1, value);
                }
                if attrs & ATTR_WRITABLE != 0 {
                    Prop::Data {
                        value: Value::mapped(slot),
                        attrs,
                    }
                } else {
                    Prop::Data { value, attrs }
                }
            }
            (_, new) => new,
        };
        self.store_prop(o, key, new);
        Ok(true)
    }

    fn string_index_is_own(&self, o: ObjRef, key: PropKey) -> bool {
        let heap = &self.agent.heap;
        match (heap.slot(o, 0).as_string(), key) {
            (Some(s), PropKey::Index(index)) => index < heap.str_len(s),
            _ => false,
        }
    }

    /// 10.4.2.4 ArraySetLength.
    fn array_set_length(&mut self, array: ObjRef, desc: &Descriptor) -> JsResult<bool> {
        let mut new_len = None;
        if let Some(value) = desc.value {
            // Both conversions happen (and can run script) before anything
            // is looked at.
            let as_u32 = self.to_uint32(value)?;
            let as_number = self.to_number(value)?;
            if f64::from(as_u32) != as_number {
                return Err(self.range_error("Invalid array length"));
            }
            new_len = Some(as_u32);
        }
        let heap = &mut self.agent.heap;
        let i = heap.idx(array);
        let writable = !heap.objects[i].has(F_K1);
        if desc.configurable == Some(true) || desc.enumerable == Some(true) || desc.is_accessor() {
            return Ok(false);
        }
        if !writable && desc.writable == Some(true) {
            return Ok(false);
        }
        let old_len = heap.array_len(i);
        let mut ok = true;
        if let Some(new_len) = new_len
            && new_len != old_len
        {
            if !writable {
                return Ok(false);
            }
            if heap.objects[i].has(F_SPARSE) {
                if new_len < old_len {
                    let mut final_len = new_len;
                    if let Some(table) = heap.sparse_of_mut(i) {
                        // From the top down, stopping at the first element
                        // that cannot be deleted.
                        while let Some((&index, prop)) = table.map.range(new_len..).next_back() {
                            if prop.attrs & ATTR_CONFIGURABLE == 0 {
                                final_len = index + 1;
                                ok = false;
                                break;
                            }
                            table.map.remove(&index);
                        }
                        table.length = final_len;
                    }
                } else if let Some(table) = heap.sparse_of_mut(i) {
                    table.length = new_len;
                }
            } else if new_len < old_len {
                heap.dense_set_len(i, new_len);
            } else if u64::from(new_len) <= u64::from(old_len) + DENSE_GAP
                && Heap::dense_growth_ok(heap.dense_capacity(i), u64::from(new_len))
                && heap.dense_set_len(i, new_len)
            {
            } else {
                heap.make_sparse(i).length = new_len;
            }
        }
        if desc.writable == Some(false) {
            self.agent.heap.objects[i].set_flag(F_K1);
        }
        Ok(ok)
    }

    /// Defines an own property without any check: for objects under
    /// construction, where the property is known to be definable.
    pub(crate) fn define_direct(&mut self, o: ObjRef, key: PropKey, value: Value, attrs: u8) {
        self.store_prop(o, key, Prop::Data { value, attrs });
    }

    /// Defines an own accessor property without any check.
    pub(crate) fn define_accessor_direct(
        &mut self,
        o: ObjRef,
        key: PropKey,
        get: Value,
        set: Value,
        attrs: u8,
    ) {
        self.store_prop(o, key, Prop::Accessor { get, set, attrs });
    }

    /// 7.3.5 CreateDataProperty. False: refused.
    pub fn create_data_property(
        &mut self,
        o: ObjRef,
        key: PropKey,
        value: Value,
    ) -> JsResult<bool> {
        // A new property of a plain extensible object needs no validation.
        let heap = &mut self.agent.heap;
        let i = heap.idx(o);
        let rec = heap.objects[i];
        if rec.is_plain()
            && !rec.has(F_NONEXT)
            && let PropKey::Key(k) = key
            && heap.lookup(i, k).is_none()
        {
            heap.add_property(i, k, ATTR_DEFAULT, value);
            return Ok(true);
        }
        self.define_own_property(o, key, &Descriptor::data(value, ATTR_DEFAULT))
    }

    /// 7.3.7 CreateDataPropertyOrThrow.
    pub fn create_data_property_or_throw(
        &mut self,
        o: ObjRef,
        key: PropKey,
        value: Value,
    ) -> JsResult<()> {
        if self.create_data_property(o, key, value)? {
            Ok(())
        } else {
            let name = self.key_display(key);
            Err(self.type_error(&format!("Cannot define property '{name}'")))
        }
    }

    /// 7.3.8 DefinePropertyOrThrow.
    pub fn define_property_or_throw(
        &mut self,
        o: ObjRef,
        key: PropKey,
        desc: &Descriptor,
    ) -> JsResult<()> {
        if self.define_own_property(o, key, desc)? {
            Ok(())
        } else {
            let name = self.key_display(key);
            Err(self.type_error(&format!("Cannot redefine property '{name}'")))
        }
    }

    // ----- [[Delete]], [[OwnPropertyKeys]] -----

    /// `o.[[Delete]](key)`. False: the property is not configurable.
    pub fn delete(&mut self, o: ObjRef, key: PropKey) -> JsResult<bool> {
        match self.agent.heap.kind(o) {
            Kind::Proxy => return self.proxy_delete(o, key),
            Kind::TypedArray => {
                if let Some(index) = self.numeric_key(key) {
                    return Ok(!self.ta_valid_index(o, index));
                }
            }
            _ => {}
        }
        let Some(prop) = self.get_own_property_ordinary(o, key) else {
            return Ok(true);
        };
        if !prop.configurable() {
            return Ok(false);
        }
        let heap = &mut self.agent.heap;
        let i = heap.idx(o);
        match key {
            PropKey::Index(index) => heap.element_remove(i, index),
            PropKey::Key(k) => heap.remove_property(i, k),
        }
        Ok(true)
    }

    /// `DeletePropertyOrThrow`.
    pub fn delete_or_throw(&mut self, o: ObjRef, key: PropKey) -> JsResult<()> {
        if self.delete(o, key)? {
            Ok(())
        } else {
            let name = self.key_display(key);
            Err(self.type_error(&format!("Cannot delete property '{name}'")))
        }
    }

    /// `o.[[OwnPropertyKeys]]()`: indices ascending, then strings, then
    /// symbols, each in creation order. The keys are rooted (see
    /// `Cx::root`): they stay valid while script runs.
    pub fn own_keys(&mut self, o: ObjRef) -> JsResult<Vec<PropKey>> {
        let heap = &self.agent.heap;
        let i = heap.idx(o);
        let rec = heap.objects[i];
        if rec.kind() == Kind::Proxy {
            return self.proxy_own_keys(o);
        }
        if rec.has(F_LAZY) {
            self.materialize(o);
        }
        let mut keys = Vec::new();
        if rec.kind() == Kind::TypedArray {
            self.ta_index_keys(o, &mut keys)?;
        }
        let heap = &self.agent.heap;
        if rec.kind() == Kind::StringObj
            && let Some(s) = heap.slots.get(rec.slots, 0).as_string()
        {
            keys.extend((0..heap.str_len(s)).map(PropKey::Index));
        }
        match heap.sparse_of(i) {
            Some(table) => keys.extend(table.map.keys().map(|&k| PropKey::Index(k))),
            None => {
                for (index, value) in heap.dense(i).iter().enumerate() {
                    if !value.is_hole() {
                        keys.push(PropKey::Index(index as u32));
                    }
                }
            }
        }
        if rec.kind() == Kind::Array {
            keys.push(PropKey::Key(self.agent.names.length));
        }
        let mut props = Vec::new();
        heap.own_properties(i, &mut props);
        let first_named = keys.len();
        keys.extend(
            props
                .iter()
                .filter(|(k, _, _)| !k.is_symbol())
                .map(|&(k, _, _)| PropKey::Key(k)),
        );
        keys.extend(
            props
                .iter()
                .filter(|(k, _, _)| k.is_symbol())
                .map(|&(k, _, _)| PropKey::Key(k)),
        );
        for key in keys.iter().skip(first_named) {
            if let PropKey::Key(k) = *key {
                let value = self.agent.heap.key_value(k);
                self.agent.roots.push(value);
            }
        }
        Ok(keys)
    }

    // ----- prototype and extensibility -----

    /// `o.[[GetPrototypeOf]]()`: an object or null.
    pub fn get_prototype_of(&mut self, o: ObjRef) -> JsResult<Value> {
        let heap = &self.agent.heap;
        let i = heap.idx(o);
        if heap.objects[i].kind() == Kind::Proxy {
            return self.proxy_get_prototype_of(o);
        }
        Ok(heap.prototype(i))
    }

    /// `o.[[SetPrototypeOf]](proto)`. False: refused.
    pub fn set_prototype_of(&mut self, o: ObjRef, proto: Value) -> JsResult<bool> {
        if self.agent.heap.kind(o) == Kind::Proxy {
            return self.proxy_set_prototype_of(o, proto);
        }
        let heap = &mut self.agent.heap;
        let i = heap.idx(o);
        if heap.prototype(i) == proto {
            return Ok(true);
        }
        let rec = heap.objects[i];
        // Not extensible, or an immutable prototype exotic object.
        if rec.has(F_NONEXT) || (rec.kind() == Kind::Ordinary && rec.has(F_K2)) {
            return Ok(false);
        }
        let mut p = proto;
        while let Some(ancestor) = p.as_object() {
            if ancestor == o {
                return Ok(false);
            }
            let ai = heap.idx(ancestor);
            // 10.1.2.1 step 7.c.iii.1: stop if ancestor has non-ordinary [[GetPrototypeOf]].
            if heap.objects[ai].kind() == Kind::Proxy {
                break;
            }
            p = heap.prototype(ai);
        }
        heap.set_prototype(i, proto);
        Ok(true)
    }

    pub fn is_extensible(&mut self, o: ObjRef) -> JsResult<bool> {
        let rec = self.agent.heap.rec(o);
        if rec.kind() == Kind::Proxy {
            return self.proxy_is_extensible(o);
        }
        Ok(!rec.has(F_NONEXT))
    }

    pub fn prevent_extensions(&mut self, o: ObjRef) -> JsResult<bool> {
        match self.agent.heap.kind(o) {
            Kind::Proxy => return self.proxy_prevent_extensions(o),
            Kind::TypedArray if !self.ta_fixed_length(o) => return Ok(false),
            _ => {}
        }
        self.agent.heap.rec_mut(o).set_flag(F_NONEXT);
        Ok(true)
    }

    // ----- what an object is -----

    #[inline]
    pub fn is_callable(&self, value: Value) -> bool {
        match value.as_object() {
            Some(o) => {
                let rec = self.agent.heap.rec(o);
                rec.kind().is_function() || (rec.kind() == Kind::Proxy && rec.has(F_K1))
            }
            None => false,
        }
    }

    pub fn is_constructor(&self, value: Value) -> bool {
        let Some(o) = value.as_object() else {
            return false;
        };
        let heap = &self.agent.heap;
        match heap.kind(o) {
            Kind::Closure => match heap.slot(o, 0).as_code() {
                Some((script, func)) => self
                    .agent
                    .scripts
                    .get(script as usize)
                    .and_then(|s| s.as_ref())
                    .and_then(|s| s.code.head(func))
                    .is_some_and(|f| f.flags.has(CodeFlags::CONSTRUCTOR)),
                None => false,
            },
            Kind::Native => match heap.slot(o, 0).as_raw() {
                Some(id) => self
                    .agent
                    .natives
                    .get(id as usize)
                    .is_some_and(|spec| spec.is_constructor()),
                None => false,
            },
            Kind::Bound => heap.rec(o).has(F_K1),
            Kind::Proxy => heap.rec(o).has(F_K2),
            _ => false,
        }
    }

    /// 7.2.2 IsArray.
    pub fn is_array(&mut self, value: Value) -> JsResult<bool> {
        let Some(mut o) = value.as_object() else {
            return Ok(false);
        };
        loop {
            match self.agent.heap.kind(o) {
                Kind::Array => return Ok(true),
                Kind::Proxy => {
                    self.tick()?;
                    if self.agent.heap.slot(o, 1).is_null() {
                        return Err(self.type_error(
                            "Cannot perform 'isArray' on a proxy that has been revoked",
                        ));
                    }
                    match self.agent.heap.slot(o, 0).as_object() {
                        Some(target) => o = target,
                        None => return Ok(false),
                    }
                }
                _ => return Ok(false),
            }
        }
    }

    /// The kind of an object, for natives that need a brand check.
    pub(crate) fn kind_of(&self, value: Value) -> Option<Kind> {
        value.as_object().map(|o| self.agent.heap.kind(o))
    }

    /// 7.3.19 LengthOfArrayLike.
    pub fn length_of(&mut self, o: ObjRef) -> JsResult<u64> {
        let heap = &self.agent.heap;
        let i = heap.idx(o);
        if heap.objects[i].kind() == Kind::Array {
            return Ok(u64::from(heap.array_len(i)));
        }
        let key = PropKey::Key(self.agent.names.length);
        let value = self.get(o, key, Value::object(o))?;
        self.to_length(value)
    }

    /// 10.1.13 OrdinaryCreateFromConstructor, the prototype part: the
    /// `prototype` of `new_target` if it is an object, else the intrinsic
    /// of `new_target`'s realm.
    pub fn prototype_from_constructor(
        &mut self,
        new_target: Value,
        fallback: Intrinsic,
    ) -> JsResult<ObjRef> {
        let Some(constructor) = new_target.as_object() else {
            return Ok(self.intrinsic(fallback));
        };
        let key = PropKey::Key(self.agent.names.prototype);
        let proto = self.get(constructor, key, new_target)?;
        if let Some(p) = proto.as_object() {
            return Ok(p);
        }
        let realm = self.function_realm(constructor)?;
        Ok(self.intrinsic_in(realm, fallback))
    }
}
