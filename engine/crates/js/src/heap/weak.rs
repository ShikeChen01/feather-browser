//! `WeakRef` targets and `FinalizationRegistry` cells (ECMA-262 26.1,
//! 26.2): side tables the collector does not trace through, cleared after
//! marking.
//!
//! A `WeakRef` object's slot 0 is the id of its target in `weak_refs`. A
//! `FinalizationRegistry` object's slot 0 is the id of its cells in
//! `registries` and slot 1 its cleanup callback. A cell holds its target
//! and its unregister token weakly and its held value strongly (traced
//! with the registry object). After marking, `clear_weak` empties the
//! `WeakRef`s whose target died, takes the cells whose target died (their
//! held values wait in the registry's `pending` list for the cleanup job)
//! and forgets dead tokens.

use super::{Heap, Kind};
use crate::value::{ObjRef, Value};

/// What a `WeakRef` or a cell is charged against the heap limit.
pub(crate) const WEAK_REF_BYTES: usize = 8;
pub(crate) const CELL_BYTES: usize = 24;
const REGISTRY_BYTES: usize = 64;

#[derive(Clone, Copy)]
pub(crate) struct Cell {
    pub target: Value,
    pub held: Value,
    /// `undefined` when there is none.
    pub token: Value,
}

pub(crate) struct Registry {
    /// The `FinalizationRegistry` object.
    pub owner: ObjRef,
    pub realm: u32,
    pub cells: Vec<Cell>,
    /// Held values of cells whose target died, for the cleanup job.
    pub pending: std::collections::VecDeque<Value>,
    /// A cleanup job is queued.
    pub queued: bool,
}

impl Heap {
    /// A new `WeakRef` of `target`.
    pub(crate) fn alloc_weak_ref(&mut self, proto: Value, target: Value) -> ObjRef {
        let shape = self.shapes.root(proto, 1);
        if !self.may_grow(WEAK_REF_BYTES) {
            return ObjRef::new(0, 0);
        }
        let obj = self.alloc_object(Kind::WeakRef, shape, 1);
        if obj.index == 0 {
            return obj;
        }
        let id = if let Some(id) = self.weak_refs_free.pop() {
            self.weak_refs[id as usize] = target;
            id
        } else {
            if self.weak_refs.len() >= u32::MAX as usize || self.weak_refs.try_reserve(1).is_err() {
                self.set_poison("out of memory");
                return ObjRef::new(0, 0);
            }
            self.weak_refs.push(target);
            (self.weak_refs.len() - 1) as u32
        };
        self.weak_bytes += WEAK_REF_BYTES;
        self.set_slot(obj, 0, Value::raw(id));
        obj
    }

    /// The target of a `WeakRef` (`undefined` once it died), or `None`
    /// for anything else.
    pub(crate) fn weak_ref_target(&self, obj: ObjRef) -> Option<Value> {
        let rec = self.objects.get(obj.index as usize)?;
        if rec.generation() != obj.generation || rec.kind() != Kind::WeakRef {
            return None;
        }
        let id = self.slots.get(rec.slots, 0).as_raw()?;
        self.weak_refs.get(id as usize).copied()
    }

    /// A new `FinalizationRegistry` with `cleanup` as its callback.
    pub(crate) fn alloc_registry(&mut self, proto: Value, cleanup: Value, realm: u32) -> ObjRef {
        let shape = self.shapes.root(proto, 2);
        if !self.may_grow(REGISTRY_BYTES) {
            return ObjRef::new(0, 0);
        }
        let obj = self.alloc_object(Kind::FinalizationRegistry, shape, 2);
        if obj.index == 0 {
            return obj;
        }
        let data = Registry {
            owner: obj,
            realm,
            cells: Vec::new(),
            pending: std::collections::VecDeque::new(),
            queued: false,
        };
        let id = if let Some(id) = self.registries_free.pop() {
            self.registries[id as usize] = Some(data);
            id
        } else {
            if self.registries.len() >= u32::MAX as usize || self.registries.try_reserve(1).is_err()
            {
                self.set_poison("out of memory");
                return ObjRef::new(0, 0);
            }
            self.registries.push(Some(data));
            (self.registries.len() - 1) as u32
        };
        self.weak_bytes += REGISTRY_BYTES;
        self.set_slot(obj, 0, Value::raw(id));
        self.set_slot(obj, 1, cleanup);
        obj
    }

    /// The cells id of a `FinalizationRegistry`, or `None` for anything else.
    pub(crate) fn registry_id(&self, obj: ObjRef) -> Option<u32> {
        let rec = self.objects.get(obj.index as usize)?;
        if rec.generation() != obj.generation || rec.kind() != Kind::FinalizationRegistry {
            return None;
        }
        self.slots.get(rec.slots, 0).as_raw()
    }

    pub(crate) fn registry(&mut self, id: u32) -> Option<&mut Registry> {
        self.registries.get_mut(id as usize)?.as_mut()
    }

    /// Adds a cell. False if the heap refuses to grow.
    pub(crate) fn registry_register(&mut self, id: u32, cell: Cell) -> bool {
        if !self.may_grow(CELL_BYTES) {
            return false;
        }
        let Some(registry) = self.registries.get_mut(id as usize).and_then(|r| r.as_mut()) else {
            return false;
        };
        if registry.cells.try_reserve(1).is_err() {
            self.set_poison("out of memory");
            return false;
        }
        let held = cell.held;
        registry.cells.push(cell);
        self.shade(held);
        self.weak_bytes += CELL_BYTES;
        true
    }

    /// Removes the cells registered with `token`; true if there was one.
    pub(crate) fn registry_unregister(&mut self, id: u32, token: Value) -> bool {
        let Some(registry) = self.registries.get_mut(id as usize).and_then(|r| r.as_mut()) else {
            return false;
        };
        let before = registry.cells.len();
        // Tokens are objects or symbols, where SameValue is identity.
        registry.cells.retain(|cell| cell.token.bits() != token.bits());
        let removed = before - registry.cells.len();
        self.weak_bytes = self.weak_bytes.saturating_sub(removed * CELL_BYTES);
        removed > 0
    }

    /// Frees the side-table entry of a `WeakRef` or `FinalizationRegistry`
    /// being freed.
    pub(crate) fn free_weak_object(&mut self, kind: Kind, slots: u32) {
        let Some(id) = self.slots.get(slots, 0).as_raw() else {
            return;
        };
        if kind == Kind::WeakRef {
            if let Some(slot) = self.weak_refs.get_mut(id as usize) {
                *slot = Value::UNDEFINED;
                self.weak_refs_free.push(id);
                self.weak_bytes = self.weak_bytes.saturating_sub(WEAK_REF_BYTES);
            }
        } else if let Some(slot) = self.registries.get_mut(id as usize)
            && let Some(registry) = slot.take()
        {
            let bytes = REGISTRY_BYTES + (registry.cells.len() + registry.pending.len()) * CELL_BYTES;
            self.weak_bytes = self.weak_bytes.saturating_sub(bytes);
            self.registries_free.push(id);
        }
    }

    /// Marks the held values of a registry being traced.
    pub(crate) fn trace_registry(&mut self, id: u32) {
        let Some(Some(registry)) = self.registries.get(id as usize) else {
            return;
        };
        let mut values = std::mem::take(&mut self.marks.values);
        values.clear();
        values.extend(registry.cells.iter().map(|cell| cell.held));
        values.extend(registry.pending.iter().copied());
        for &value in &values {
            if !value.is_number() {
                self.mark_value(value);
            }
        }
        self.marks.values = values;
    }

    /// After marking: empties `WeakRef`s and cells whose target died and
    /// forgets dead unregister tokens. Gives the registries that now have
    /// held values to clean up and no cleanup job queued (marking them
    /// queued), with their realms.
    pub(crate) fn clear_weak(&mut self) -> Vec<(ObjRef, u32)> {
        for index in 0..self.weak_refs.len() {
            let target = self.weak_refs[index];
            if !target.is_undefined() && !self.is_weak_key_marked(target) {
                self.weak_refs[index] = Value::UNDEFINED;
            }
        }
        let mut cleanup = Vec::new();
        for index in 0..self.registries.len() {
            let Some(mut registry) = self.registries[index].take() else {
                continue;
            };
            if self.is_weak_key_marked(Value::object(registry.owner)) {
                // Kept in registration order, and so are the held values.
                let mut kept = 0;
                for at in 0..registry.cells.len() {
                    let mut cell = registry.cells[at];
                    if self.is_weak_key_marked(cell.target) {
                        if !cell.token.is_undefined() && !self.is_weak_key_marked(cell.token) {
                            cell.token = Value::UNDEFINED;
                        }
                        registry.cells[kept] = cell;
                        kept += 1;
                    } else if registry.pending.try_reserve(1).is_ok() {
                        registry.pending.push_back(cell.held);
                    } else {
                        self.weak_bytes = self.weak_bytes.saturating_sub(CELL_BYTES);
                    }
                }
                registry.cells.truncate(kept);
                if !registry.pending.is_empty() && !registry.queued {
                    registry.queued = true;
                    cleanup.push((registry.owner, registry.realm));
                }
            }
            self.registries[index] = Some(registry);
        }
        cleanup
    }

    /// Takes the next held value waiting for `id`'s cleanup callback.
    pub(crate) fn registry_take_pending(&mut self, id: u32) -> Option<Value> {
        let registry = self.registries.get_mut(id as usize)?.as_mut()?;
        let held = registry.pending.pop_front()?;
        self.weak_bytes = self.weak_bytes.saturating_sub(CELL_BYTES);
        Some(held)
    }
}
