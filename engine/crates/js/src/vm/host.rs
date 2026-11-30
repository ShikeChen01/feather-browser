//! Objects of the embedder and the collector's questions to it.
//!
//! A *host object* is an ordinary object (every internal method is the
//! ordinary one) of kind `Host`, made by [`Cx::new_host_object`]. Its first
//! internal slot is a 53-bit data word that only the host reads (a DOM
//! binding keeps an interface tag and a node id there); further internal
//! slots hold values the host wants kept with the object, which the
//! collector traces like properties. Script cannot see or change any of
//! them.
//!
//! Wrappers that the host may drop and make again need weak treatment: the
//! host tells the collector which of its values to keep *if* some other
//! value is reachable ([`Host::trace_weak`], an ephemeron-style fixpoint
//! step), and learns afterwards which of its values died
//! ([`Host::after_collection`], through [`Liveness`]).

use super::Cx;
use crate::heap::{Heap, Kind};
use crate::value::{ObjRef, Value};

/// The largest data word a host object holds (2^53 - 1).
pub const MAX_HOST_DATA: u64 = (1 << 53) - 1;

/// Asked by [`Host::trace_weak`]: what is marked so far, and marks more.
pub struct WeakTracer<'h> {
    pub(crate) heap: &'h mut Heap,
    pub(crate) marked_any: bool,
}

impl WeakTracer<'_> {
    /// Whether `value` is reachable from what was marked so far (always
    /// true for numbers and other values that are not heap things).
    pub fn is_marked(&self, value: Value) -> bool {
        self.heap.is_value_marked_pub(value)
    }

    /// Marks `value` and everything it reaches.
    pub fn mark(&mut self, value: Value) {
        if !self.heap.is_value_marked_pub(value) {
            self.marked_any = true;
            self.heap.mark_value(value);
        }
    }
}

/// Handed to [`Host::after_collection`]: tells live values from dead ones.
pub struct Liveness<'h> {
    pub(crate) heap: &'h Heap,
}

impl Liveness<'_> {
    /// Whether `value` still names what it named before the collection.
    pub fn is_live(&self, value: Value) -> bool {
        self.heap.value_is_live(value)
    }
}

impl Heap {
    /// True if `value` refers to a thing that exists (no stale reference).
    pub(crate) fn value_is_live(&self, value: Value) -> bool {
        match value.as_object() {
            Some(o) => self
                .objects
                .get(o.index as usize)
                .is_some_and(|rec| rec.generation() == o.generation && rec.kind_bits() != 0),
            None => true,
        }
    }
}

impl Cx<'_> {
    /// A new host object with the prototype `proto` (an object or null),
    /// the data word `data` (at most [`MAX_HOST_DATA`]; larger words are
    /// cut to 53 bits) and `extra` further internal values.
    pub fn new_host_object(&mut self, proto: Value, data: u64, extra: &[Value]) -> ObjRef {
        let extra = extra.get(..extra.len().min(32)).unwrap_or(extra);
        let reserved = 1 + extra.len();
        let o = self.new_object_of(Kind::Host, proto, reserved);
        let heap = &mut self.agent.heap;
        heap.set_slot(o, 0, Value::double((data & MAX_HOST_DATA) as f64));
        for (index, value) in extra.iter().enumerate() {
            heap.set_slot(o, 1 + index, *value);
        }
        o
    }

    /// The data word of a host object; `None` for any other value (and for
    /// a stale reference).
    pub fn host_data(&self, value: Value) -> Option<u64> {
        let o = value.as_object()?;
        let heap = &self.agent.heap;
        if !heap.value_is_live(value) || heap.kind(o) != Kind::Host {
            return None;
        }
        let word = heap.slot(o, 0).as_number()?;
        Some(word as u64)
    }

    /// Replaces the data word of a host object (nothing for other objects).
    pub fn set_host_data(&mut self, o: ObjRef, data: u64) {
        let heap = &mut self.agent.heap;
        if heap.value_is_live(Value::object(o)) && heap.kind(o) == Kind::Host {
            heap.set_slot(o, 0, Value::double((data & MAX_HOST_DATA) as f64));
        }
    }

    /// Extra internal value `index` of a host object (undefined if absent).
    pub fn host_slot(&self, o: ObjRef, index: usize) -> Value {
        let heap = &self.agent.heap;
        if !heap.value_is_live(Value::object(o)) || heap.kind(o) != Kind::Host {
            return Value::UNDEFINED;
        }
        if 1 + index >= usize::from(heap.reserved_slots(o)) {
            return Value::UNDEFINED;
        }
        heap.slot(o, 1 + index)
    }

    /// Sets extra internal value `index` of a host object, if it has one.
    pub fn set_host_slot(&mut self, o: ObjRef, index: usize, value: Value) {
        let heap = &mut self.agent.heap;
        if !heap.value_is_live(Value::object(o)) || heap.kind(o) != Kind::Host {
            return;
        }
        if 1 + index < usize::from(heap.reserved_slots(o)) {
            heap.set_slot(o, 1 + index, value);
        }
    }

    /// A proxy of the (non-callable) object `target` with the handler
    /// `handler` (10.5.14 ProxyCreate), for a host that gives an object
    /// exotic behaviour through native traps (a live collection's indexed
    /// properties, say).
    pub fn new_proxy(&mut self, target: ObjRef, handler: ObjRef) -> ObjRef {
        let proxy = self.new_object_of(Kind::Proxy, Value::NULL, 2);
        let heap = &mut self.agent.heap;
        heap.set_slot(proxy, 0, Value::object(target));
        heap.set_slot(proxy, 1, Value::object(handler));
        proxy
    }

    /// The target of a proxy that is not revoked; `None` for other values.
    /// A host method called on a proxy of its own object finds the object
    /// with this.
    pub fn proxy_target(&self, value: Value) -> Option<ObjRef> {
        let o = value.as_object()?;
        let heap = &self.agent.heap;
        if !heap.value_is_live(value) || heap.kind(o) != Kind::Proxy {
            return None;
        }
        if heap.slot(o, 1).is_null() {
            return None;
        }
        heap.slot(o, 0).as_object()
    }

    /// Whether `value` names a thing that exists: false for a reference
    /// to an object the collector has freed.
    pub fn is_live(&self, value: Value) -> bool {
        self.agent.heap.value_is_live(value)
    }
}

impl super::Agent {
    /// Whether `value` names a thing that exists.
    pub fn is_live(&self, value: Value) -> bool {
        self.heap.value_is_live(value)
    }

    /// The data word of a host object, as [`Cx::host_data`].
    pub fn host_data_of(&self, value: Value) -> Option<u64> {
        let o = value.as_object()?;
        if !self.heap.value_is_live(value) || self.heap.kind(o) != Kind::Host {
            return None;
        }
        Some(self.heap.slot(o, 0).as_number()? as u64)
    }
}

impl Heap {
    fn reserved_slots(&self, o: ObjRef) -> u8 {
        let shape = self.rec(o).shape;
        self.shapes.get(shape).reserved
    }
}
