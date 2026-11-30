//! `ArrayBuffer` (25.1, with resizable buffers and `transfer`),
//! `SharedArrayBuffer` (25.2, growable) and `DataView` (25.3).
//!
//! The bytes live in `Heap::buffers` (`heap::buffer`); a data view is a
//! four-slot record (`vm::typed`).

use super::{define_tag, species_constructor};
use crate::heap::{Kind, WellKnown};
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::typed::{ElemType, Numeric, TRACKING, View};
use crate::vm::{Cx, Intrinsic, JsResult};

static SPECIES: NativeSpec = NativeSpec::function("[Symbol.species]", 0, species);

fn species(_cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    Ok(this)
}

// ===== allocation =====

/// 25.1.3.1 AllocateArrayBuffer (and 25.2.2.1 AllocateSharedArrayBuffer).
pub(crate) fn allocate_buffer(
    cx: &mut Cx<'_>,
    new_target: Value,
    fallback: Intrinsic,
    len: u64,
    max: Option<u64>,
    shared: bool,
) -> JsResult<ObjRef> {
    if let Some(max) = max
        && len > max
    {
        return Err(cx.range_error("byteLength is larger than maxByteLength"));
    }
    let proto = cx.prototype_from_constructor(new_target, fallback)?;
    new_buffer(cx, Value::object(proto), len, max, shared)
}

/// CreateByteDataBlock and the object, once the prototype is known.
pub(crate) fn new_buffer(
    cx: &mut Cx<'_>,
    proto: Value,
    len: u64,
    max: Option<u64>,
    shared: bool,
) -> JsResult<ObjRef> {
    let limit = cx.agent.limits.heap_bytes as u64;
    if len > limit || max.is_some_and(|m| m > limit) {
        return Err(cx.range_error("Array buffer allocation failed"));
    }
    let max = max.map(|m| m as usize);
    match cx.agent.heap.alloc_buffer(proto, len as usize, max, shared) {
        Some(buffer) => {
            if let Some(why) = cx.agent.heap.poison() {
                return Err(cx.poisoned(why));
            }
            Ok(buffer)
        }
        None => Err(cx.range_error("Array buffer allocation failed")),
    }
}

/// A fresh `%ArrayBuffer%` of `len` zero bytes in the current realm.
pub(crate) fn new_array_buffer(cx: &mut Cx<'_>, len: u64) -> JsResult<ObjRef> {
    let proto = cx.intrinsic(Intrinsic::ArrayBufferPrototype);
    new_buffer(cx, Value::object(proto), len, None, false)
}

/// GetArrayBufferMaxByteLengthOption.
fn max_byte_length_option(cx: &mut Cx<'_>, options: Value) -> JsResult<Option<u64>> {
    let Some(object) = options.as_object() else {
        return Ok(None);
    };
    let key = cx.key("maxByteLength");
    let max = cx.get(object, key, options)?;
    if max.is_undefined() {
        return Ok(None);
    }
    Ok(Some(cx.to_index(max)?))
}

/// Copies `count` bytes between two buffers (or within one).
pub(crate) fn copy_bytes(
    cx: &mut Cx<'_>,
    from: ObjRef,
    from_index: usize,
    to: ObjRef,
    to_index: usize,
    count: usize,
) {
    let heap = &mut cx.agent.heap;
    let (Some(src), Some(dst)) = (heap.buffer_id(from), heap.buffer_id(to)) else {
        return;
    };
    if src == dst {
        if let Some(b) = heap.buffer_mut(src)
            && from_index.checked_add(count).is_some_and(|e| e <= b.bytes.len())
            && to_index.checked_add(count).is_some_and(|e| e <= b.bytes.len())
        {
            b.bytes.copy_within(from_index..from_index + count, to_index);
        }
        return;
    }
    let chunk: Vec<u8> = match heap
        .buffer(src)
        .and_then(|b| b.bytes.get(from_index..from_index.checked_add(count)?))
    {
        Some(bytes) => bytes.to_vec(),
        None => return,
    };
    if let Some(b) = heap.buffer_mut(dst)
        && let Some(target) = b
            .bytes
            .get_mut(to_index..to_index.saturating_add(chunk.len()))
    {
        target.copy_from_slice(&chunk);
    }
}

impl Cx<'_> {
    /// DetachArrayBuffer, for the host (`$262.detachArrayBuffer`, the
    /// transfer of a buffer to a worker): a `TypeError` for anything but
    /// an `ArrayBuffer`.
    pub fn detach_array_buffer(&mut self, value: Value) -> JsResult<()> {
        let heap = &mut self.agent.heap;
        match value.as_object() {
            Some(o) if heap.kind(o) == Kind::ArrayBuffer && !heap.is_shared_buffer(o) => {
                if let Some(id) = heap.buffer_id(o) {
                    heap.detach_buffer(id);
                }
                Ok(())
            }
            _ => Err(self.type_error("Not an ArrayBuffer")),
        }
    }

    /// A new `ArrayBuffer` of the current realm whose bytes are `bytes`,
    /// moved in, not copied (what the host fetched or decoded). A
    /// `RangeError` when the heap cannot take that many.
    pub fn new_array_buffer_from(&mut self, bytes: Vec<u8>) -> JsResult<ObjRef> {
        let len = bytes.len();
        if len as u64 > self.agent.limits.heap_bytes as u64 || !self.agent.heap.can_hold(len) {
            return Err(self.range_error("Array buffer allocation failed"));
        }
        let proto = Value::object(self.intrinsic(Intrinsic::ArrayBufferPrototype));
        match self.agent.heap.alloc_buffer_from(proto, bytes, len, None, false) {
            Some(buffer) => {
                if let Some(why) = self.agent.heap.poison() {
                    return Err(self.poisoned(why));
                }
                Ok(buffer)
            }
            None => Err(self.range_error("Array buffer allocation failed")),
        }
    }

    /// A new `Uint8Array` of the current realm over a new `ArrayBuffer`
    /// whose bytes are `bytes` (moved in, as `new_array_buffer_from`).
    pub fn new_uint8_array_from(&mut self, bytes: Vec<u8>) -> JsResult<ObjRef> {
        let len = bytes.len();
        let buffer = self.new_array_buffer_from(bytes)?;
        let mark = self.roots_mark();
        self.root(Value::object(buffer));
        let array = super::typed_array::uint8_array_over(self, buffer, len);
        self.reset_roots(mark);
        Ok(array)
    }

    /// Is `value` an `ArrayBuffer` or `SharedArrayBuffer`?
    pub fn is_array_buffer(&self, value: Value) -> bool {
        value
            .as_object()
            .is_some_and(|o| self.agent.heap.kind(o) == Kind::ArrayBuffer)
    }

    /// The bytes of an array buffer, or of the part of the buffer a typed
    /// array or data view looks at (empty when detached or out of
    /// bounds): for the host, which reads what script built.
    pub fn buffer_bytes(&self, value: Value) -> Option<Vec<u8>> {
        let o = value.as_object()?;
        let heap = &self.agent.heap;
        match heap.kind(o) {
            Kind::ArrayBuffer => Some(heap.buffer_of(o)?.bytes.clone()),
            Kind::TypedArray => {
                let v = self.view_parts(o)?;
                let len = self.view_elements(&v).unwrap_or(0) * v.ty.size();
                let bytes = &heap.buffer_of(v.buffer)?.bytes;
                Some(bytes.get(v.offset..v.offset + len).unwrap_or(&[]).to_vec())
            }
            Kind::DataView => {
                let v = self.view_parts(o)?;
                let len = self.view_byte_length(&v).unwrap_or(0);
                let bytes = &heap.buffer_of(v.buffer)?.bytes;
                Some(bytes.get(v.offset..v.offset + len).unwrap_or(&[]).to_vec())
            }
            _ => None,
        }
    }
}

// =========================================================================
// ArrayBuffer
// =========================================================================

static AB_CTOR: NativeSpec = NativeSpec::constructor("ArrayBuffer", 1, ab_construct);
static AB_STATICS: &[NativeSpec] = &[NativeSpec::function("isView", 1, ab_is_view)];
static AB_PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("resize", 1, ab_resize),
    NativeSpec::function("slice", 2, ab_slice),
    NativeSpec::function("transfer", 0, ab_transfer),
    NativeSpec::function("transferToFixedLength", 0, ab_transfer_fixed),
];
static AB_BYTE_LENGTH: NativeSpec = NativeSpec::function("byteLength", 0, ab_byte_length);
static AB_MAX_BYTE_LENGTH: NativeSpec =
    NativeSpec::function("maxByteLength", 0, ab_max_byte_length);
static AB_RESIZABLE: NativeSpec = NativeSpec::function("resizable", 0, ab_resizable);
static AB_DETACHED: NativeSpec = NativeSpec::function("detached", 0, ab_detached);

pub(super) fn create_array_buffer(cx: &mut Cx<'_>) {
    let proto = cx.new_object();
    cx.set_intrinsic(Intrinsic::ArrayBufferPrototype, proto);
    let constructor = cx.make_constructor(&AB_CTOR, proto);
    cx.set_intrinsic(Intrinsic::ArrayBuffer, constructor);
    cx.define_functions(constructor, AB_STATICS);
    cx.define_accessor(constructor, WellKnown::Species.key(), Some(&SPECIES), None);
    cx.define_functions(proto, AB_PROTOTYPE);
    for spec in [&AB_BYTE_LENGTH, &AB_MAX_BYTE_LENGTH, &AB_RESIZABLE, &AB_DETACHED] {
        let key = cx.key(spec.name);
        cx.define_accessor(proto, key, Some(spec), None);
    }
    define_tag(cx, proto, "ArrayBuffer");
}

/// The buffer `this` is, if it is one of the right kind.
fn this_buffer(cx: &mut Cx<'_>, this: Value, shared: bool, what: &str) -> JsResult<(ObjRef, u32)> {
    if let Some(o) = this.as_object() {
        let heap = &cx.agent.heap;
        if heap.kind(o) == Kind::ArrayBuffer
            && heap.is_shared_buffer(o) == shared
            && let Some(id) = heap.buffer_id(o)
        {
            return Ok((o, id));
        }
    }
    Err(cx.type_error(&format!("Method {what} called on incompatible receiver")))
}

/// (byte length, detached, max) of a buffer.
fn buffer_state(cx: &Cx<'_>, id: u32) -> (usize, bool, Option<usize>) {
    match cx.agent.heap.buffer(id) {
        Some(b) => (b.bytes.len(), b.detached, b.max),
        None => (0, true, None),
    }
}

fn ab_construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Constructor ArrayBuffer requires 'new'"));
    }
    let len = cx.to_index(args.get(cx, 0))?;
    let max = max_byte_length_option(cx, args.get(cx, 1))?;
    let buffer = allocate_buffer(
        cx,
        args.new_target,
        Intrinsic::ArrayBufferPrototype,
        len,
        max,
        false,
    )?;
    Ok(Value::object(buffer))
}

fn ab_is_view(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let arg = args.get(cx, 0);
    Ok(Value::boolean(matches!(
        cx.kind_of(arg),
        Some(Kind::TypedArray | Kind::DataView)
    )))
}

fn ab_byte_length(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, id) = this_buffer(cx, this, false, "ArrayBuffer.prototype.byteLength")?;
    let (len, _, _) = buffer_state(cx, id);
    Ok(Value::from_usize(len))
}

fn ab_max_byte_length(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, id) = this_buffer(cx, this, false, "ArrayBuffer.prototype.maxByteLength")?;
    let (len, detached, max) = buffer_state(cx, id);
    if detached {
        return Ok(Value::int(0));
    }
    Ok(Value::from_usize(max.unwrap_or(len)))
}

fn ab_resizable(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, id) = this_buffer(cx, this, false, "ArrayBuffer.prototype.resizable")?;
    let (_, _, max) = buffer_state(cx, id);
    Ok(Value::boolean(max.is_some()))
}

fn ab_detached(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, id) = this_buffer(cx, this, false, "ArrayBuffer.prototype.detached")?;
    let (_, detached, _) = buffer_state(cx, id);
    Ok(Value::boolean(detached))
}

/// 25.1.6.6 ArrayBuffer.prototype.resize.
fn ab_resize(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (_, id) = this_buffer(cx, this, false, "ArrayBuffer.prototype.resize")?;
    if buffer_state(cx, id).2.is_none() {
        return Err(cx.type_error("ArrayBuffer.prototype.resize: the buffer is not resizable"));
    }
    let new_len = cx.to_index(args.get(cx, 0))?;
    let (_, detached, max) = buffer_state(cx, id);
    if detached {
        return Err(cx.type_error("ArrayBuffer.prototype.resize: the buffer is detached"));
    }
    if new_len > max.unwrap_or(0) as u64 {
        return Err(cx.range_error("ArrayBuffer.prototype.resize: length above maxByteLength"));
    }
    if !cx.agent.heap.resize_buffer(id, new_len as usize) {
        return Err(cx.range_error("Array buffer allocation failed"));
    }
    Ok(Value::UNDEFINED)
}

/// The clamped `start`, `end` arguments of `slice`.
fn slice_range(cx: &mut Cx<'_>, args: Args, len: usize) -> JsResult<(usize, usize)> {
    let len = len as u64;
    let first = cx.to_relative_index(args.get(cx, 0), len, 0)?;
    let end = args.get(cx, 1);
    let last = cx.to_relative_index(end, len, len)?;
    Ok((first as usize, last.max(first) as usize))
}

/// 25.1.6.7 ArrayBuffer.prototype.slice and 25.2.5.6 for shared buffers.
fn buffer_slice(cx: &mut Cx<'_>, this: Value, args: Args, shared: bool) -> JsResult<Value> {
    let name = if shared {
        "SharedArrayBuffer.prototype.slice"
    } else {
        "ArrayBuffer.prototype.slice"
    };
    let (object, id) = this_buffer(cx, this, shared, name)?;
    if buffer_state(cx, id).1 {
        return Err(cx.type_error("Cannot slice a detached ArrayBuffer"));
    }
    let (len, _, _) = buffer_state(cx, id);
    let (first, last) = slice_range(cx, args, len)?;
    let new_len = last - first;
    let default = if shared {
        Intrinsic::SharedArrayBuffer
    } else {
        Intrinsic::ArrayBuffer
    };
    let constructor = species_constructor(cx, object, default)?;
    let new = cx.construct(constructor, &[Value::from_usize(new_len)], constructor)?;
    let Some(new_obj) = new.as_object() else {
        return Err(cx.type_error("Species constructor did not return an ArrayBuffer"));
    };
    let heap = &cx.agent.heap;
    let ok_kind = heap.kind(new_obj) == Kind::ArrayBuffer && heap.is_shared_buffer(new_obj) == shared;
    if !ok_kind {
        return Err(cx.type_error("Species constructor did not return an ArrayBuffer"));
    }
    let Some(new_id) = heap.buffer_id(new_obj) else {
        return Err(cx.type_error("Species constructor did not return an ArrayBuffer"));
    };
    let (new_actual, new_detached, _) = buffer_state(cx, new_id);
    if new_detached {
        return Err(cx.type_error("Species constructor returned a detached ArrayBuffer"));
    }
    if new_obj == object {
        return Err(cx.type_error("Species constructor returned the same ArrayBuffer"));
    }
    if new_actual < new_len {
        return Err(cx.type_error("Species constructor returned a too small ArrayBuffer"));
    }
    let (current, detached, _) = buffer_state(cx, id);
    if detached {
        return Err(cx.type_error("Cannot slice a detached ArrayBuffer"));
    }
    if first < current {
        let count = new_len.min(current - first);
        copy_bytes(cx, object, first, new_obj, 0, count);
    }
    Ok(new)
}

fn ab_slice(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    buffer_slice(cx, this, args, false)
}

/// 25.1.3.3 ArrayBufferCopyAndDetach.
fn copy_and_detach(cx: &mut Cx<'_>, this: Value, args: Args, preserve: bool) -> JsResult<Value> {
    let name = if preserve {
        "ArrayBuffer.prototype.transfer"
    } else {
        "ArrayBuffer.prototype.transferToFixedLength"
    };
    let (_, id) = this_buffer(cx, this, false, name)?;
    let new_length = args.get(cx, 0);
    let new_len = if new_length.is_undefined() {
        buffer_state(cx, id).0 as u64
    } else {
        cx.to_index(new_length)?
    };
    let (old_len, detached, max) = buffer_state(cx, id);
    if detached {
        return Err(cx.type_error("Cannot transfer a detached ArrayBuffer"));
    }
    let new_max = if preserve { max } else { None };
    if let Some(m) = new_max
        && new_len > m as u64
    {
        return Err(cx.range_error("byteLength is larger than maxByteLength"));
    }
    let limit = cx.agent.limits.heap_bytes as u64;
    if new_len > limit
        || (new_len as usize > old_len && !cx.agent.heap.can_hold(new_len as usize - old_len))
    {
        return Err(cx.range_error("Array buffer allocation failed"));
    }
    let bytes = cx.agent.heap.detach_buffer(id);
    let proto = cx.intrinsic(Intrinsic::ArrayBufferPrototype);
    match cx
        .agent
        .heap
        .alloc_buffer_from(Value::object(proto), bytes, new_len as usize, new_max, false)
    {
        Some(buffer) => {
            if let Some(why) = cx.agent.heap.poison() {
                return Err(cx.poisoned(why));
            }
            Ok(Value::object(buffer))
        }
        None => Err(cx.range_error("Array buffer allocation failed")),
    }
}

fn ab_transfer(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    copy_and_detach(cx, this, args, true)
}

fn ab_transfer_fixed(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    copy_and_detach(cx, this, args, false)
}

// =========================================================================
// SharedArrayBuffer
// =========================================================================

static SAB_CTOR: NativeSpec = NativeSpec::constructor("SharedArrayBuffer", 1, sab_construct);
static SAB_PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("grow", 1, sab_grow),
    NativeSpec::function("slice", 2, sab_slice),
];
static SAB_BYTE_LENGTH: NativeSpec = NativeSpec::function("byteLength", 0, sab_byte_length);
static SAB_MAX_BYTE_LENGTH: NativeSpec =
    NativeSpec::function("maxByteLength", 0, sab_max_byte_length);
static SAB_GROWABLE: NativeSpec = NativeSpec::function("growable", 0, sab_growable);

pub(super) fn create_shared_array_buffer(cx: &mut Cx<'_>) {
    let proto = cx.new_object();
    cx.set_intrinsic(Intrinsic::SharedArrayBufferPrototype, proto);
    let constructor = cx.make_constructor(&SAB_CTOR, proto);
    cx.set_intrinsic(Intrinsic::SharedArrayBuffer, constructor);
    cx.define_accessor(constructor, WellKnown::Species.key(), Some(&SPECIES), None);
    cx.define_functions(proto, SAB_PROTOTYPE);
    for spec in [&SAB_BYTE_LENGTH, &SAB_GROWABLE, &SAB_MAX_BYTE_LENGTH] {
        let key = cx.key(spec.name);
        cx.define_accessor(proto, key, Some(spec), None);
    }
    define_tag(cx, proto, "SharedArrayBuffer");
}

fn sab_construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Constructor SharedArrayBuffer requires 'new'"));
    }
    let len = cx.to_index(args.get(cx, 0))?;
    let max = max_byte_length_option(cx, args.get(cx, 1))?;
    let buffer = allocate_buffer(
        cx,
        args.new_target,
        Intrinsic::SharedArrayBufferPrototype,
        len,
        max,
        true,
    )?;
    Ok(Value::object(buffer))
}

fn sab_byte_length(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, id) = this_buffer(cx, this, true, "SharedArrayBuffer.prototype.byteLength")?;
    Ok(Value::from_usize(buffer_state(cx, id).0))
}

fn sab_max_byte_length(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, id) = this_buffer(cx, this, true, "SharedArrayBuffer.prototype.maxByteLength")?;
    let (len, _, max) = buffer_state(cx, id);
    Ok(Value::from_usize(max.unwrap_or(len)))
}

fn sab_growable(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, id) = this_buffer(cx, this, true, "SharedArrayBuffer.prototype.growable")?;
    Ok(Value::boolean(buffer_state(cx, id).2.is_some()))
}

/// 25.2.5.3 SharedArrayBuffer.prototype.grow.
fn sab_grow(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (_, id) = this_buffer(cx, this, true, "SharedArrayBuffer.prototype.grow")?;
    if buffer_state(cx, id).2.is_none() {
        return Err(cx.type_error("SharedArrayBuffer.prototype.grow: the buffer is not growable"));
    }
    let new_len = cx.to_index(args.get(cx, 0))?;
    let (len, _, max) = buffer_state(cx, id);
    if new_len > max.unwrap_or(0) as u64 {
        return Err(cx.range_error("SharedArrayBuffer.prototype.grow: length above maxByteLength"));
    }
    if (new_len as usize) < len {
        return Err(cx.range_error("SharedArrayBuffer.prototype.grow: cannot shrink"));
    }
    if !cx.agent.heap.resize_buffer(id, new_len as usize) {
        return Err(cx.range_error("Array buffer allocation failed"));
    }
    Ok(Value::UNDEFINED)
}

fn sab_slice(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    buffer_slice(cx, this, args, true)
}

// =========================================================================
// DataView
// =========================================================================

static DV_CTOR: NativeSpec = NativeSpec::constructor("DataView", 1, dv_construct);
static DV_BUFFER: NativeSpec = NativeSpec::function("buffer", 0, dv_buffer);
static DV_BYTE_LENGTH: NativeSpec = NativeSpec::function("byteLength", 0, dv_byte_length);
static DV_BYTE_OFFSET: NativeSpec = NativeSpec::function("byteOffset", 0, dv_byte_offset);

macro_rules! view_methods {
    ($($get:ident $set:ident $ty:ident $gname:literal $sname:literal;)*) => {
        $(
            fn $get(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
                get_view_value(cx, this, args, ElemType::$ty)
            }
            fn $set(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
                set_view_value(cx, this, args, ElemType::$ty)
            }
        )*
        static DV_PROTOTYPE: &[NativeSpec] = &[
            $(
                NativeSpec::function($gname, 1, $get),
                NativeSpec::function($sname, 2, $set),
            )*
        ];
    };
}

view_methods! {
    get_big_int64 set_big_int64 BigInt64 "getBigInt64" "setBigInt64";
    get_big_uint64 set_big_uint64 BigUint64 "getBigUint64" "setBigUint64";
    get_float16 set_float16 Float16 "getFloat16" "setFloat16";
    get_float32 set_float32 Float32 "getFloat32" "setFloat32";
    get_float64 set_float64 Float64 "getFloat64" "setFloat64";
    get_int8 set_int8 Int8 "getInt8" "setInt8";
    get_int16 set_int16 Int16 "getInt16" "setInt16";
    get_int32 set_int32 Int32 "getInt32" "setInt32";
    get_uint8 set_uint8 Uint8 "getUint8" "setUint8";
    get_uint16 set_uint16 Uint16 "getUint16" "setUint16";
    get_uint32 set_uint32 Uint32 "getUint32" "setUint32";
}

pub(super) fn create_data_view(cx: &mut Cx<'_>) {
    let proto = cx.new_object();
    cx.set_intrinsic(Intrinsic::DataViewPrototype, proto);
    let constructor = cx.make_constructor(&DV_CTOR, proto);
    cx.set_intrinsic(Intrinsic::DataView, constructor);
    cx.define_functions(proto, DV_PROTOTYPE);
    for spec in [&DV_BUFFER, &DV_BYTE_LENGTH, &DV_BYTE_OFFSET] {
        let key = cx.key(spec.name);
        cx.define_accessor(proto, key, Some(spec), None);
    }
    define_tag(cx, proto, "DataView");
}

/// Makes a view record (typed array or data view) of `kind`.
pub(crate) fn new_view(cx: &mut Cx<'_>, kind: Kind, proto: ObjRef, view: &View) -> ObjRef {
    let shape = cx.agent.heap.shapes.root(Value::object(proto), 4);
    let o = cx.agent.heap.alloc_object(kind, shape, 4);
    set_view(cx, o, view);
    o
}

/// Fills the slots of a view record.
pub(crate) fn set_view(cx: &mut Cx<'_>, o: ObjRef, view: &View) {
    let meta = view.ty as u32 | if view.tracking { TRACKING } else { 0 };
    let heap = &mut cx.agent.heap;
    heap.set_slot(o, 0, Value::object(view.buffer));
    heap.set_slot(o, 1, Value::raw(meta));
    heap.set_slot(o, 2, Value::from_usize(view.offset));
    heap.set_slot(o, 3, Value::from_usize(if view.tracking { 0 } else { view.length }));
}

/// 25.3.2.1 DataView ( buffer [ , byteOffset [ , byteLength ] ] ).
fn dv_construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Constructor DataView requires 'new'"));
    }
    let buffer_value = args.get(cx, 0);
    let buffer = match buffer_value.as_object() {
        Some(o) if cx.agent.heap.kind(o) == Kind::ArrayBuffer => o,
        _ => return Err(cx.type_error("First argument to DataView constructor must be an ArrayBuffer")),
    };
    let Some(id) = cx.agent.heap.buffer_id(buffer) else {
        return Err(cx.type_error("First argument to DataView constructor must be an ArrayBuffer"));
    };
    let offset = cx.to_index(args.get(cx, 1))?;
    let (len, detached, max) = buffer_state(cx, id);
    if detached {
        return Err(cx.type_error("Cannot construct a DataView on a detached ArrayBuffer"));
    }
    if offset > len as u64 {
        return Err(cx.range_error("Start offset is outside the bounds of the buffer"));
    }
    let fixed = max.is_none();
    let length_arg = args.get(cx, 2);
    let (view_len, tracking) = if length_arg.is_undefined() {
        if fixed {
            (len as u64 - offset, false)
        } else {
            (0, true)
        }
    } else {
        let view_len = cx.to_index(length_arg)?;
        if offset + view_len > len as u64 {
            return Err(cx.range_error("Invalid DataView length"));
        }
        (view_len, false)
    };
    let proto = cx.prototype_from_constructor(args.new_target, Intrinsic::DataViewPrototype)?;
    let (len, detached, _) = buffer_state(cx, id);
    if detached {
        return Err(cx.type_error("Cannot construct a DataView on a detached ArrayBuffer"));
    }
    if offset > len as u64 {
        return Err(cx.range_error("Start offset is outside the bounds of the buffer"));
    }
    if !length_arg.is_undefined() && offset + view_len > len as u64 {
        return Err(cx.range_error("Invalid DataView length"));
    }
    let view = View {
        buffer,
        ty: ElemType::Uint8,
        offset: offset as usize,
        length: view_len as usize,
        tracking,
    };
    Ok(Value::object(new_view(cx, Kind::DataView, proto, &view)))
}

fn this_view(cx: &mut Cx<'_>, this: Value, what: &str) -> JsResult<View> {
    if let Some(o) = this.as_object()
        && cx.agent.heap.kind(o) == Kind::DataView
        && let Some(v) = cx.view_parts(o)
    {
        return Ok(v);
    }
    Err(cx.type_error(&format!("Method DataView.prototype.{what} called on incompatible receiver")))
}

fn dv_buffer(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let v = this_view(cx, this, "buffer")?;
    Ok(Value::object(v.buffer))
}

fn dv_byte_length(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let v = this_view(cx, this, "byteLength")?;
    // A detached or out-of-bounds view reads as 0 (25.3.4.2 step 5).
    Ok(Value::from_usize(cx.view_byte_length(&v).unwrap_or(0)))
}

fn dv_byte_offset(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let v = this_view(cx, this, "byteOffset")?;
    if cx.view_byte_length(&v).is_none() {
        return Ok(Value::int(0));
    }
    Ok(Value::from_usize(v.offset))
}

/// 25.3.1.5 GetViewValue.
fn get_view_value(cx: &mut Cx<'_>, this: Value, args: Args, ty: ElemType) -> JsResult<Value> {
    let v = this_view(cx, this, "get")?;
    let index = cx.to_index(args.get(cx, 0))?;
    let little = cx.to_boolean(args.get(cx, 1));
    let Some(view_size) = cx.view_byte_length(&v) else {
        return Err(cx.type_error("DataView is out of bounds"));
    };
    if index.saturating_add(ty.size() as u64) > view_size as u64 {
        return Err(cx.range_error("Offset is outside the bounds of the DataView"));
    }
    Ok(cx.read_buffer(v.buffer, index as usize + v.offset, ty, little))
}

/// 25.3.1.6 SetViewValue.
fn set_view_value(cx: &mut Cx<'_>, this: Value, args: Args, ty: ElemType) -> JsResult<Value> {
    let v = this_view(cx, this, "set")?;
    let index = cx.to_index(args.get(cx, 0))?;
    let value = args.get(cx, 1);
    let n: Numeric = cx.numeric_for(ty, value)?;
    let little = cx.to_boolean(args.get(cx, 2));
    let Some(view_size) = cx.view_byte_length(&v) else {
        return Err(cx.type_error("DataView is out of bounds"));
    };
    if index.saturating_add(ty.size() as u64) > view_size as u64 {
        return Err(cx.range_error("Offset is outside the bounds of the DataView"));
    }
    cx.write_buffer(v.buffer, index as usize + v.offset, ty, n, little);
    Ok(Value::UNDEFINED)
}
