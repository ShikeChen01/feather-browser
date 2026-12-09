//! The bytes of `ArrayBuffer` and `SharedArrayBuffer` objects.
//!
//! A buffer object (`Kind::ArrayBuffer`) has one internal slot, the id of
//! a [`BufferData`] in `Heap::buffers`. The bytes are one `Vec<u8>` per
//! buffer, counted against the heap limit; the collector frees them when
//! the object dies. Typed arrays and data views are small records that
//! name the buffer object (`vm::typed`); nothing is boxed per element.

use super::{F_K1, Heap, Kind, ObjRef};
use crate::value::Value;

/// Bytes charged for a buffer besides its data.
pub(crate) const BUFFER_BASE_BYTES: usize = 48;

/// The data block of one buffer.
pub(crate) struct BufferData {
    pub bytes: Vec<u8>,
    /// `[[ArrayBufferMaxByteLength]]` of a resizable (or growable shared)
    /// buffer; `None` for a fixed-length one.
    pub max: Option<usize>,
    /// Detached (25.1.3.5): no bytes, length 0, forever.
    pub detached: bool,
}

impl Heap {
    /// Could `bytes` more be held without passing the hard limit? Unlike
    /// an object allocation, a buffer too large is a `RangeError` for the
    /// script (CreateByteDataBlock), not a termination.
    pub(crate) fn can_hold(&self, bytes: usize) -> bool {
        let hard = self.limit.saturating_add(self.limit / 4);
        self.bytes()
            .saturating_add(bytes)
            .saturating_add(BUFFER_BASE_BYTES)
            <= hard.saturating_add(self.free_bytes())
    }

    /// A new buffer object of `len` zero bytes. `None` when the bytes
    /// cannot be had (the caller throws a `RangeError`); a dummy object
    /// with the heap poisoned when the record itself cannot.
    pub(crate) fn alloc_buffer(
        &mut self,
        proto: Value,
        len: usize,
        max: Option<usize>,
        shared: bool,
    ) -> Option<ObjRef> {
        self.alloc_buffer_from(proto, Vec::new(), len, max, shared)
    }

    /// The same with `bytes` as the start of the data (cut or zero-filled
    /// to `len`): `transfer` moves a buffer's bytes without copying them.
    pub(crate) fn alloc_buffer_from(
        &mut self,
        proto: Value,
        mut bytes: Vec<u8>,
        len: usize,
        max: Option<usize>,
        shared: bool,
    ) -> Option<ObjRef> {
        let extra = len.saturating_sub(bytes.len());
        if !self.can_hold(extra) {
            return None;
        }
        if bytes.len() > len {
            bytes.truncate(len);
            bytes.shrink_to_fit();
        } else {
            if bytes.try_reserve_exact(extra).is_err() {
                return None;
            }
            bytes.resize(len, 0);
        }
        let shape = self.shapes.root(proto, 1);
        let obj = self.alloc_object(Kind::ArrayBuffer, shape, 1);
        if obj.index == 0 {
            return Some(obj);
        }
        if self.buffers_free.is_empty()
            && (self.buffers.len() >= u32::MAX as usize || self.buffers.try_reserve(1).is_err())
        {
            self.set_poison("out of memory");
            return Some(ObjRef::new(0, 0));
        }
        let charged = BUFFER_BASE_BYTES + len;
        let data = BufferData {
            bytes,
            max,
            detached: false,
        };
        let id = if let Some(id) = self.buffers_free.pop() {
            self.buffers[id as usize] = Some(data);
            id
        } else {
            self.buffers.push(Some(data));
            (self.buffers.len() - 1) as u32
        };
        self.buffer_bytes += charged;
        self.charge(charged);
        self.set_slot(obj, 0, Value::raw(id));
        if shared {
            self.rec_mut(obj).set_flag(F_K1);
        }
        Some(obj)
    }

    /// The id of the bytes of a buffer object.
    #[inline]
    pub(crate) fn buffer_id(&self, obj: ObjRef) -> Option<u32> {
        let i = self.idx(obj);
        let rec = &self.objects[i];
        if rec.kind() != Kind::ArrayBuffer {
            return None;
        }
        self.slots.get(rec.slots, 0).as_raw()
    }

    #[inline]
    pub(crate) fn buffer(&self, id: u32) -> Option<&BufferData> {
        self.buffers.get(id as usize).and_then(|b| b.as_ref())
    }

    #[inline]
    pub(crate) fn buffer_mut(&mut self, id: u32) -> Option<&mut BufferData> {
        self.buffers.get_mut(id as usize).and_then(|b| b.as_mut())
    }

    /// The data of a buffer object.
    #[inline]
    pub(crate) fn buffer_of(&self, obj: ObjRef) -> Option<&BufferData> {
        self.buffer_id(obj).and_then(|id| self.buffer(id))
    }

    /// Is the buffer object a `SharedArrayBuffer`?
    #[inline]
    pub(crate) fn is_shared_buffer(&self, obj: ObjRef) -> bool {
        let rec = self.rec(obj);
        rec.kind() == Kind::ArrayBuffer && rec.has(F_K1)
    }

    /// Changes the length of a buffer, zero-filling what is new. False
    /// when the bytes cannot be had.
    pub(crate) fn resize_buffer(&mut self, id: u32, len: usize) -> bool {
        let Some(old) = self.buffer(id).map(|b| b.bytes.len()) else {
            return false;
        };
        if len > old {
            if !self.can_hold(len - old) {
                return false;
            }
            let Some(b) = self.buffer_mut(id) else {
                return false;
            };
            if b.bytes.try_reserve_exact(len - old).is_err() {
                return false;
            }
            b.bytes.resize(len, 0);
            self.buffer_bytes += len - old;
            self.charge(len - old);
        } else if let Some(b) = self.buffer_mut(id) {
            b.bytes.truncate(len);
            if b.bytes.capacity() > len.saturating_mul(2).max(64) {
                b.bytes.shrink_to_fit();
            }
            self.buffer_bytes = self.buffer_bytes.saturating_sub(old - len);
        }
        true
    }

    /// DetachArrayBuffer: the bytes go (and are returned, for `transfer`).
    pub(crate) fn detach_buffer(&mut self, id: u32) -> Vec<u8> {
        let Some(b) = self.buffer_mut(id) else {
            return Vec::new();
        };
        let bytes = std::mem::take(&mut b.bytes);
        b.detached = true;
        self.buffer_bytes = self.buffer_bytes.saturating_sub(bytes.len());
        bytes
    }

    /// Frees the data of a dead buffer object. Collector only.
    pub(crate) fn free_buffer(&mut self, slots: u32) {
        if let Some(id) = self.slots.get(slots, 0).as_raw()
            && let Some(slot) = self.buffers.get_mut(id as usize)
            && let Some(data) = slot.take()
        {
            self.buffer_bytes = self
                .buffer_bytes
                .saturating_sub(BUFFER_BASE_BYTES + data.bytes.len());
            self.buffers_free.push(id);
        }
    }
}
