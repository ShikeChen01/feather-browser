//! The collector: precise, non-moving mark-and-sweep, stop-the-world.
//!
//! The agent drives it (`Agent::collect` in `vm/mod.rs`): it starts a
//! collection, marks every root, lets the heap trace, and has it sweep.
//! Marking uses an explicit worklist, never recursion. A collection happens
//! only at a safepoint; an allocation merely asks for one.
//!
//! What is traced from an object: its shape chain (with the keys and the
//! prototype the shapes name), every slot of its slot block (so the
//! internal slots of each kind need no code of their own), and its
//! elements. Strings keep the halves of a rope and their interned twin;
//! symbols keep their description. A closure's code value keeps its linked
//! script, whose keys the agent marks.
//!
//! References found during marking are checked for generation: a stale one
//! (a register a function has not yet written in this activation may hold
//! a value from an earlier call) is skipped, not followed.

use super::{F_SPARSE, Heap, Key, Kind, class_capacity};
use crate::value::Value;

#[derive(Default)]
pub(crate) struct Marks {
    objects: Vec<u64>,
    strings: Vec<u64>,
    symbols: Vec<u64>,
    bigints: Vec<u64>,
    shapes: Vec<u64>,
    scripts: Vec<u64>,
    work: Vec<u32>,
    string_work: Vec<u32>,
    /// Linked scripts marked since the agent last asked.
    new_scripts: Vec<u32>,
}

#[inline]
fn test_and_set(bits: &mut Vec<u64>, index: usize) -> bool {
    let (word, bit) = (index / 64, 1u64 << (index % 64));
    if word >= bits.len() {
        bits.resize(word + 1, 0);
    }
    let was = bits[word] & bit != 0;
    bits[word] |= bit;
    was
}

#[inline]
fn test(bits: &[u64], index: usize) -> bool {
    bits.get(index / 64)
        .is_some_and(|word| word & (1u64 << (index % 64)) != 0)
}

fn reset(bits: &mut Vec<u64>, len: usize) {
    bits.clear();
    bits.resize(len.div_ceil(64), 0);
}

/// What a collection did.
#[derive(Clone, Copy, Debug, Default)]
pub struct GcStats {
    pub objects_freed: usize,
    pub strings_freed: usize,
    pub shapes_freed: usize,
    /// Bytes in use after the collection.
    pub live_bytes: usize,
}

impl Heap {
    /// Starts a collection: nothing is marked.
    pub(crate) fn begin_collection(&mut self) {
        let marks = &mut self.marks;
        reset(&mut marks.objects, self.objects.len());
        reset(&mut marks.strings, self.strings.len());
        reset(&mut marks.symbols, self.symbols.len());
        reset(&mut marks.bigints, self.bigints.len());
        reset(&mut marks.shapes, self.shapes.len());
        marks.scripts.clear();
        marks.work.clear();
        marks.string_work.clear();
        marks.new_scripts.clear();
        // The dummy record and its shape.
        test_and_set(&mut marks.objects, 0);
        marks.work.push(0);
    }

    /// Marks whatever `value` refers to.
    #[inline]
    pub(crate) fn mark_value(&mut self, value: Value) {
        if value.is_number() {
            return;
        }
        if let Some(o) = value.as_object() {
            let index = o.index as usize;
            match self.objects.get(index) {
                Some(rec) if rec.generation() == o.generation && rec.kind_bits() != 0 => {}
                _ => return,
            }
            if !test_and_set(&mut self.marks.objects, index) {
                self.marks.work.push(o.index);
            }
        } else if let Some(s) = value.as_string() {
            if self.strings.generation_of(s.index as usize) == Some(s.generation) {
                self.mark_string(s.index);
            }
        } else if let Some(s) = value.as_symbol() {
            if self
                .symbols
                .get(s.index as usize)
                .is_some_and(|rec| rec.live && rec.generation == s.generation)
            {
                self.mark_symbol(s.index);
            }
        } else if let Some(b) = value.as_bigint() {
            if self
                .bigints
                .get(b.index as usize)
                .is_some_and(|rec| rec.live && rec.generation == b.generation)
            {
                test_and_set(&mut self.marks.bigints, b.index as usize);
            }
        } else if let Some((script, _)) = value.as_code() {
            self.mark_script(script);
        }
    }

    /// Marks an object by reference.
    #[inline]
    pub(crate) fn mark_object(&mut self, o: crate::value::ObjRef) {
        self.mark_value(Value::object(o));
    }

    fn mark_string(&mut self, index: u32) {
        if self.strings.is_live(index as usize)
            && !test_and_set(&mut self.marks.strings, index as usize)
        {
            self.marks.string_work.push(index);
        }
    }

    fn mark_symbol(&mut self, index: u32) {
        if !test_and_set(&mut self.marks.symbols, index as usize) {
            let description = self.symbols[index as usize].description;
            self.mark_value(description);
        }
    }

    /// Marks the string or symbol a key names.
    pub(crate) fn mark_key(&mut self, key: Key) {
        if key.0 == 0 {
            return;
        }
        if key.is_symbol() {
            if (key.index() as usize) < self.symbols.len() {
                self.mark_symbol(key.index());
            }
        } else {
            self.mark_string(key.index());
        }
    }

    /// Marks a linked script; the agent then marks what it refers to.
    pub(crate) fn mark_script(&mut self, script: u32) {
        if !test_and_set(&mut self.marks.scripts, script as usize) {
            self.marks.new_scripts.push(script);
        }
    }

    /// A linked script that became marked and whose roots the agent has not
    /// yet reported.
    pub(crate) fn take_marked_script(&mut self) -> Option<u32> {
        self.marks.new_scripts.pop()
    }

    pub(crate) fn script_is_marked(&self, script: u32) -> bool {
        test(&self.marks.scripts, script as usize)
    }

    pub(crate) fn mark_shape(&mut self, mut id: u32) {
        while id != 0 && !test_and_set(&mut self.marks.shapes, id as usize) {
            let shape = self.shapes.get(id);
            let (parent, key, proto) = (shape.parent, shape.key, shape.proto);
            if shape.dict.is_some() {
                let mut props = Vec::new();
                self.shapes.properties(id, &mut props);
                for (key, _, _) in props {
                    self.mark_key(key);
                }
            }
            self.mark_key(key);
            self.mark_value(proto);
            id = parent;
        }
    }

    /// Traces from everything marked so far until nothing is left to visit.
    pub(crate) fn trace(&mut self) {
        loop {
            if let Some(index) = self.marks.work.pop() {
                let rec = self.objects[index as usize];
                self.mark_shape(rec.shape);
                let cap = class_capacity(rec.class());
                for at in 0..cap {
                    let value = self.slots.get(rec.slots, at);
                    if !value.is_number() {
                        self.mark_value(value);
                    }
                }
                if rec.has(F_SPARSE) {
                    let values: Vec<Value> = self
                        .sparse
                        .get(rec.elems as usize)
                        .map(|t| t.map.values().map(|p| p.value).collect())
                        .unwrap_or_default();
                    for value in values {
                        self.mark_value(value);
                    }
                } else if rec.elems != 0 {
                    let len = self.dense_len(index as usize) as usize;
                    for at in 0..len {
                        let value = self.slots.get(rec.elems, at + 1);
                        if !value.is_number() {
                            self.mark_value(value);
                        }
                    }
                }
            } else if let Some(index) = self.marks.string_work.pop() {
                let (left, right, atom) = self.strings.children(index);
                for child in [left, right, atom] {
                    if child != 0 {
                        self.mark_string(child);
                    }
                }
            } else {
                break;
            }
        }
    }

    /// Frees everything unmarked and sets the next collection's trigger.
    pub(crate) fn sweep(&mut self) -> GcStats {
        let mut stats = GcStats::default();
        let mut live_objects = 0usize;
        for index in 1..self.objects.len() {
            if self.objects[index].kind() == Kind::Free {
                continue;
            }
            if test(&self.marks.objects, index) {
                live_objects += 1;
            } else {
                self.free_object(index);
                stats.objects_freed += 1;
            }
        }
        let marks = &self.marks.strings;
        stats.strings_freed = self.strings.sweep(|index| test(marks, index));
        let first_ordinary = super::WELL_KNOWN_SYMBOLS.len() + 1;
        for index in first_ordinary..self.symbols.len() {
            let rec = &mut self.symbols[index];
            if rec.live && !test(&self.marks.symbols, index) {
                rec.live = false;
                rec.description = Value::UNDEFINED;
                rec.generation = rec.generation.wrapping_add(1);
                self.sym_free.push(index as u32);
            }
        }
        let mut live_bigint_bytes = 0usize;
        for index in 1..self.bigints.len() {
            let rec = &mut self.bigints[index];
            if !rec.live {
                continue;
            }
            if test(&self.marks.bigints, index) {
                live_bigint_bytes += super::bigint_rec_bytes(&rec.value);
            } else {
                rec.live = false;
                rec.value = feather_bigint::BigInt::zero();
                rec.generation = rec.generation.wrapping_add(1);
                self.bigint_free.push(index as u32);
            }
        }
        self.bigint_bytes = live_bigint_bytes;
        let marks = &self.marks.shapes;
        stats.shapes_freed = self.shapes.sweep(|index| test(marks, index));

        stats.live_bytes = live_objects * super::OBJECT_BYTES
            + (self.slots.data.len().saturating_sub(self.slots.free_slots)) * 8
            + self.strings.bytes()
            + (self.strings.len().saturating_sub(stats.strings_freed)) * super::STRING_BYTES
            + live_bigint_bytes;
        self.since_gc = 0;
        self.threshold = stats.live_bytes.max(1 << 20);
        self.gc_pending = false;
        self.collections += 1;
        stats
    }
}

#[cfg(test)]
mod tests {
    use super::super::shape::ATTR_DEFAULT;
    use super::*;

    #[test]
    fn unreachable_things_are_freed_and_reachable_ones_kept() {
        let mut heap = Heap::new(1 << 30);
        let root = heap.shapes.root(Value::NULL, 0);
        let key = heap.intern_str("next");
        let name = heap.intern_str("name");
        // A chain a -> b -> c, and an unreachable cycle x <-> y.
        let c = heap.alloc_object(Kind::Ordinary, root, 0);
        let b = heap.alloc_object(Kind::Ordinary, root, 0);
        let a = heap.alloc_object(Kind::Array, root, 0);
        let x = heap.alloc_object(Kind::Ordinary, root, 0);
        let y = heap.alloc_object(Kind::Ordinary, root, 0);
        let text = heap.alloc_str("kept by c");
        let lost = heap.alloc_str("lost with x");
        let (ia, ib, ic, ix, iy) = (
            heap.idx(a),
            heap.idx(b),
            heap.idx(c),
            heap.idx(x),
            heap.idx(y),
        );
        heap.dense_set(ia, 0, Value::object(b));
        heap.add_property(ib, key, ATTR_DEFAULT, Value::object(c));
        heap.add_property(ic, name, ATTR_DEFAULT, Value::string(text));
        heap.add_property(ix, key, ATTR_DEFAULT, Value::object(y));
        heap.add_property(iy, key, ATTR_DEFAULT, Value::object(x));
        heap.add_property(ix, name, ATTR_DEFAULT, Value::string(lost));
        let symbol = heap.alloc_symbol(Value::string(lost));

        heap.begin_collection();
        heap.mark_value(Value::object(a));
        heap.trace();
        let stats = heap.sweep();
        assert_eq!(stats.objects_freed, 2);
        assert_eq!(heap.poison(), None);
        assert_eq!(heap.kind(a), Kind::Array);
        assert_eq!(heap.slot(c, 0), Value::string(text));
        assert_eq!(heap.str_lossy(text), "kept by c");
        assert_eq!(heap.lookup(ib, key).map(|p| p.0), Some(0));
        assert_eq!(heap.poison(), None);
        // The lost string, symbol and objects are gone; stale references
        // are detected.
        assert!(!heap.strings.is_live(lost.index as usize));
        assert!(!heap.symbols[symbol.index as usize].live);
        assert_eq!(heap.idx(x), 0);
        assert!(heap.poison().is_some());
        heap.clear_poison();
        // Keys of live shapes survive; the interned names are the same.
        assert_eq!(heap.intern_str("next"), key);
        assert_eq!(heap.intern_str("name"), name);
        // Marking tolerates the stale references it may find in registers.
        heap.begin_collection();
        heap.mark_value(Value::object(x));
        heap.mark_value(Value::string(lost));
        heap.mark_value(Value::symbol(symbol));
        heap.mark_value(Value::object(a));
        heap.trace();
        let stats = heap.sweep();
        assert_eq!(stats.objects_freed, 0);
        assert_eq!(heap.poison(), None);
    }

    #[test]
    fn shapes_nothing_uses_are_freed() {
        let mut heap = Heap::new(1 << 30);
        let root = heap.shapes.root(Value::NULL, 0);
        let keep = heap.alloc_object(Kind::Ordinary, root, 0);
        let ik = heap.idx(keep);
        let k1 = heap.intern_str("one");
        heap.add_property(ik, k1, ATTR_DEFAULT, Value::int(1));
        for n in 0..50 {
            let o = heap.alloc_object(Kind::Ordinary, root, 0);
            let i = heap.idx(o);
            let key = heap.intern_str(&format!("gone{n}"));
            heap.add_property(i, k1, ATTR_DEFAULT, Value::int(1));
            heap.add_property(i, key, ATTR_DEFAULT, Value::int(2));
        }
        let shapes_before = heap.shapes.len();
        heap.begin_collection();
        heap.mark_value(Value::object(keep));
        heap.trace();
        let stats = heap.sweep();
        assert_eq!(stats.objects_freed, 50);
        assert_eq!(stats.shapes_freed, 50);
        assert_eq!(heap.lookup(ik, k1), Some((0, ATTR_DEFAULT)));
        // Freed shapes and names are reused.
        let o = heap.alloc_object(Kind::Ordinary, root, 0);
        let i = heap.idx(o);
        let key = heap.intern_str("fresh");
        heap.add_property(i, k1, ATTR_DEFAULT, Value::int(1));
        heap.add_property(i, key, ATTR_DEFAULT, Value::int(2));
        assert_eq!(heap.shapes.len(), shapes_before);
        assert_ne!(heap.objects[i].shape, heap.objects[ik].shape);
        assert_eq!(
            heap.shapes.get(heap.objects[i].shape).parent,
            heap.objects[ik].shape
        );
    }
}
