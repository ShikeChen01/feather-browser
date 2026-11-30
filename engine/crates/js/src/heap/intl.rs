//! The Rust state of `Intl` objects.
//!
//! An `Intl` service object (`Kind::Intl`) has the id of an [`IntlState`]
//! in `Heap::intl` in its slot 0. The state owns what ICU handed out (a
//! collator, a number formatter, ...) together with the resolved options;
//! the collector drops it, and so closes the ICU handles, when the object
//! dies. Locale data stays ICU's: nothing of it is copied here.

use super::{Heap, Kind, ObjRef};
use crate::value::Value;
use std::any::Any;

/// What an `Intl` object holds outside the heap, and what it is charged.
pub(crate) struct IntlState {
    pub data: Box<dyn Any + Send>,
    pub bytes: usize,
}

/// Charged for a state besides what its owner says it costs.
const INTL_BASE_BYTES: usize = 64;

impl Heap {
    /// A new `Intl` object with the prototype `proto`, `extra` further
    /// slots (undefined) and the state `data`, charged `bytes`.
    pub(crate) fn alloc_intl(
        &mut self,
        proto: Value,
        extra: usize,
        data: Box<dyn Any + Send>,
        bytes: usize,
    ) -> ObjRef {
        let reserved = 1 + extra;
        let shape = self.shapes.root(proto, reserved as u8);
        let obj = self.alloc_object(Kind::Intl, shape, reserved);
        if obj.index == 0 {
            return obj;
        }
        if self.intl_free.is_empty()
            && (self.intl.len() >= u32::MAX as usize || self.intl.try_reserve(1).is_err())
        {
            self.set_poison("out of memory");
            return ObjRef::new(0, 0);
        }
        let charged = INTL_BASE_BYTES + bytes;
        let state = IntlState {
            data,
            bytes: charged,
        };
        let id = if let Some(id) = self.intl_free.pop() {
            self.intl[id as usize] = Some(state);
            id
        } else {
            self.intl.push(Some(state));
            (self.intl.len() - 1) as u32
        };
        self.intl_bytes += charged;
        self.charge(charged);
        self.set_slot(obj, 0, Value::raw(id));
        obj
    }

    /// The state of an `Intl` object, if `obj` is one.
    pub(crate) fn intl_state(&self, obj: ObjRef) -> Option<&(dyn Any + Send)> {
        let i = self.idx(obj);
        let rec = &self.objects[i];
        if rec.kind() != Kind::Intl {
            return None;
        }
        let id = self.slots.get(rec.slots, 0).as_raw()?;
        self.intl
            .get(id as usize)
            .and_then(|s| s.as_ref())
            .map(|s| &*s.data)
    }

    /// The same, mutable.
    pub(crate) fn intl_state_mut(&mut self, obj: ObjRef) -> Option<&mut (dyn Any + Send)> {
        let i = self.idx(obj);
        let rec = &self.objects[i];
        if rec.kind() != Kind::Intl {
            return None;
        }
        let id = self.slots.get(rec.slots, 0).as_raw()?;
        self.intl
            .get_mut(id as usize)
            .and_then(|s| s.as_mut())
            .map(|s| &mut *s.data)
    }

    /// Drops the state of a dead `Intl` object. Collector only.
    pub(crate) fn free_intl(&mut self, slots: u32) {
        if let Some(id) = self.slots.get(slots, 0).as_raw()
            && let Some(slot) = self.intl.get_mut(id as usize)
            && let Some(state) = slot.take()
        {
            self.intl_bytes = self.intl_bytes.saturating_sub(state.bytes);
            self.intl_free.push(id);
        }
    }
}
