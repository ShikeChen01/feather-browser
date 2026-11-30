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

use super::{F_SPARSE, GenState, Heap, Key, Kind, WELL_KNOWN_SYMBOLS, class_capacity, collection};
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
    /// Realms reached (`Heap::mark_realm`), and those the agent has not
    /// yet been told about.
    realms: Vec<u64>,
    new_realms: Vec<u32>,
    /// Live objects per page of the record table, counted by the sweep
    /// for `Heap::trim_objects`.
    pub(crate) page_live: Vec<u32>,
    /// Side-table ids of `Kind::WeakMap` objects marked in this collection.
    weak_maps: Vec<u32>,
    /// Scratch buffer for ephemeron values discovered in one fixpoint pass.
    ephemeron_work: Vec<Value>,
    /// Scratch buffers of the trace, kept so that marking allocates nothing
    /// once they have grown: the keys of a dictionary shape, the values of
    /// a sparse table, the private elements of an object.
    keys: Vec<(Key, u32, u8)>,
    pub(crate) values: Vec<Value>,
    privates: Vec<(crate::value::ObjRef, Value)>,
    /// Generators whose saved frame changed while marking (the barrier).
    dirty_generators: Vec<u32>,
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
    super::string::shrink_vec(bits);
}

/// What a collection did.
#[derive(Clone, Copy, Debug, Default)]
pub struct GcStats {
    pub objects_freed: usize,
    pub strings_freed: usize,
    pub shapes_freed: usize,
    /// Bytes in use after the collection.
    pub live_bytes: usize,
    /// Bytes the heap held when the collection started.
    pub bytes_before: usize,
    /// Bytes the heap's tables hold after the collection (live data, free
    /// lists and the capacity of the vectors).
    pub bytes_after: usize,
    /// How long the collection stopped the script, in nanoseconds.
    pub pause_ns: u64,
}

/// Totals over all collections of an agent.
#[derive(Clone, Copy, Debug, Default)]
pub struct GcTime {
    pub collections: u64,
    /// Sum of all pauses, in nanoseconds.
    pub total_ns: u64,
    /// The longest pause, in nanoseconds.
    pub max_pause_ns: u64,
    /// Slices of incremental marking that were not the last of their
    /// collection (each a pause of its own, counted in `total_ns`).
    pub slices: u64,
    /// The most bytes the heap held at the start of a collection, or at
    /// the last call of `Agent::heap_peak_bytes`.
    pub peak_bytes: usize,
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
        marks.realms.clear();
        marks.new_realms.clear();
        marks.weak_maps.clear();
        marks.ephemeron_work.clear();
        marks.dirty_generators.clear();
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

    pub(crate) fn has_marked_script(&self) -> bool {
        !self.marks.new_scripts.is_empty()
    }

    pub(crate) fn script_is_marked(&self, script: u32) -> bool {
        test(&self.marks.scripts, script as usize)
    }

    /// Marks a realm as reached; the agent then marks what it keeps.
    pub(crate) fn mark_realm(&mut self, realm: u32) {
        if !test_and_set(&mut self.marks.realms, realm as usize) {
            self.marks.new_realms.push(realm);
        }
    }

    pub(crate) fn take_marked_realm(&mut self) -> Option<u32> {
        self.marks.new_realms.pop()
    }

    pub(crate) fn has_marked_realm(&self) -> bool {
        !self.marks.new_realms.is_empty()
    }

    pub(crate) fn realm_is_marked(&self, realm: u32) -> bool {
        test(&self.marks.realms, realm as usize)
    }

    pub(crate) fn mark_shape(&mut self, mut id: u32) {
        while id != 0 && !test_and_set(&mut self.marks.shapes, id as usize) {
            let shape = self.shapes.get(id);
            let (parent, key, proto) = (shape.parent, shape.key, shape.proto);
            if shape.dict.is_some() {
                let mut props = std::mem::take(&mut self.marks.keys);
                props.clear();
                self.shapes.properties(id, &mut props);
                for &(key, _, _) in &props {
                    self.mark_key(key);
                }
                self.marks.keys = props;
            }
            self.mark_key(key);
            self.mark_value(proto);
            id = parent;
        }
    }

    // ----- incremental marking -----
    //
    // A large heap is marked in slices with the program running between
    // them (`Cx::collect_now`). Records made meanwhile start unmarked and
    // are kept if reachable at the end, like any other; what keeps the
    // marking right is the write barrier: a value stored into the heap
    // while marking is marked as it is stored (`SlotStore::set`, `shade`),
    // a record whose contents change wholesale is traced again
    // (`retrace`), and so is a shape an object takes. The registers,
    // frames, realms and host roots are not barriered: the last slice
    // marks them again, then finishes the trace, the weak parts and the
    // sweep in one pause.

    /// Turns the write barrier on: marking has begun.
    pub(crate) fn begin_marking(&mut self) {
        self.marking = true;
        self.slots.marking = true;
    }

    /// Turns the write barrier off, before the sweep.
    pub(crate) fn end_marking(&mut self) {
        self.marking = false;
        self.slots.marking = false;
        self.slots.shaded.clear();
        super::string::shrink_vec(&mut self.slots.shaded);
        self.marks.dirty_generators.clear();
    }

    /// The barrier for a value stored anywhere but the slot store.
    #[inline]
    pub(crate) fn shade(&mut self, value: Value) {
        if self.marking {
            self.shade_now(value);
        }
    }

    // The barriers' work is out of line: the program almost never runs
    // with marking under way, and the stores they guard are hot.
    #[cold]
    #[inline(never)]
    fn shade_now(&mut self, value: Value) {
        if value.is_cell() {
            self.mark_value(value);
        }
    }

    #[cold]
    #[inline(never)]
    fn retrace_now(&mut self, i: usize) {
        if test(&self.marks.objects, i) {
            self.marks.work.push(i as u32);
        }
    }

    #[cold]
    #[inline(never)]
    fn shade_shape_now(&mut self, id: u32) {
        self.mark_shape(id);
    }

    #[cold]
    #[inline(never)]
    fn shade_key_now(&mut self, key: Key) {
        self.mark_key(key);
    }

    /// The barrier for a record whose elements change through a borrowed
    /// slice or table: one already traced is traced again.
    #[inline]
    pub(crate) fn retrace(&mut self, i: usize) {
        if self.marking {
            self.retrace_now(i);
        }
    }

    /// The barrier for a shape an object takes.
    #[inline]
    pub(crate) fn shade_shape(&mut self, id: u32) {
        if self.marking {
            self.shade_shape_now(id);
        }
    }

    /// The barrier for a key a dictionary shape gains.
    #[inline]
    pub(crate) fn shade_key(&mut self, key: Key) {
        if self.marking {
            self.shade_key_now(key);
        }
    }

    /// The barrier for the saved frame of generator `id`.
    #[inline]
    pub(crate) fn shade_generator(&mut self, id: u32) {
        if self.marking {
            self.marks.dirty_generators.push(id);
        }
    }

    /// Marks what the barrier recorded since the last time.
    pub(crate) fn drain_barrier(&mut self) {
        let mut shaded = std::mem::take(&mut self.slots.shaded);
        for &value in &shaded {
            self.mark_value(value);
        }
        shaded.clear();
        self.slots.shaded = shaded;
        while let Some(id) = self.marks.dirty_generators.pop() {
            self.mark_generator(id);
        }
    }

    /// Whether marking has work left (records or strings to trace).
    pub(crate) fn has_mark_work(&self) -> bool {
        !self.marks.work.is_empty()
            || !self.marks.string_work.is_empty()
            || !self.slots.shaded.is_empty()
            || !self.marks.dirty_generators.is_empty()
    }

    /// What a suspended generator's saved frame refers to.
    fn mark_generator(&mut self, id: u32) {
        let Some(Some(g)) = self.generators.get(id as usize) else {
            return;
        };
        if !matches!(g.state, GenState::SuspendedStart | GenState::SuspendedYield) {
            return;
        }
        let (script, env, callee, new_target, args, this, len) =
            (g.script, g.env, g.callee, g.new_target, g.args, g.this, g.regs.len());
        self.mark_script(script);
        self.mark_value(env);
        self.mark_value(callee);
        self.mark_value(new_target);
        self.mark_value(args);
        self.mark_value(this);
        for ri in 0..len {
            let value = self
                .generators
                .get(id as usize)
                .and_then(|o| o.as_ref())
                .and_then(|g| g.regs.get(ri))
                .copied()
                .unwrap_or(Value::UNDEFINED);
            if !value.is_number() {
                self.mark_value(value);
            }
        }
    }

    /// Traces from everything marked so far until nothing is left to visit.
    pub(crate) fn trace(&mut self) {
        self.trace_some(usize::MAX);
    }

    /// Traces until about `budget` slots have been looked at, or nothing
    /// is left to visit; whether something is left.
    pub(crate) fn trace_some(&mut self, mut budget: usize) -> bool {
        loop {
            if budget == 0 {
                return self.has_mark_work();
            }
            if let Some(index) = self.marks.work.pop() {
                let rec = self.objects[index as usize];
                self.mark_shape(rec.shape);
                let cap = class_capacity(rec.class());
                budget = budget.saturating_sub(1 + cap);
                for at in 0..cap {
                    let value = self.slots.get(rec.slots, at);
                    if !value.is_number() {
                        self.mark_value(value);
                    }
                }
                if rec.has(F_SPARSE) {
                    let mut values = std::mem::take(&mut self.marks.values);
                    values.clear();
                    if let Some(t) = self.sparse.get(rec.elems as usize) {
                        values.extend(t.map.values().map(|p| p.value));
                    }
                    for &value in &values {
                        self.mark_value(value);
                    }
                    self.marks.values = values;
                } else if rec.elems != 0 {
                    let len = self.dense_len(index as usize) as usize;
                    budget = budget.saturating_sub(len);
                    for at in 0..len {
                        let value = self.slots.get(rec.elems, at + 1);
                        if !value.is_number() {
                            self.mark_value(value);
                        }
                    }
                }
                if self.track_realms
                    && rec.kind() == Kind::Native
                    && let Some(realm) = self.slots.get(rec.slots, 1).as_raw()
                {
                    self.mark_realm(realm);
                }
                if rec.kind() == Kind::Generator
                    && let Some(id) = self.slots.get(rec.slots, 0).as_raw()
                {
                    self.mark_generator(id);
                }
                if rec.kind() == Kind::Map
                    && let Some(id) = self.slots.get(rec.slots, 0).as_raw()
                    && let Some(Some(m)) = self.maps.get(id as usize)
                {
                    let len = m.entries.len();
                    for ei in 0..len {
                        let Some(entry) = self
                            .maps
                            .get(id as usize)
                            .and_then(|o| o.as_ref())
                            .and_then(|m| m.entries.get(ei))
                            .copied()
                        else {
                            break;
                        };
                        if entry.key.is_hole() {
                            continue;
                        }
                        if !entry.key.is_number() {
                            self.mark_value(entry.key);
                        }
                        if !entry.value.is_number() {
                            self.mark_value(entry.value);
                        }
                    }
                } else if rec.kind() == Kind::Set
                    && let Some(id) = self.slots.get(rec.slots, 0).as_raw()
                    && let Some(Some(s)) = self.sets.get(id as usize)
                {
                    let len = s.entries.len();
                    for ei in 0..len {
                        let Some(entry) = self
                            .sets
                            .get(id as usize)
                            .and_then(|o| o.as_ref())
                            .and_then(|s| s.entries.get(ei))
                            .copied()
                        else {
                            break;
                        };
                        if !entry.is_hole() && !entry.is_number() {
                            self.mark_value(entry);
                        }
                    }
                } else if rec.kind() == Kind::WeakMap
                    && let Some(id) = self.slots.get(rec.slots, 0).as_raw()
                {
                    // Do NOT trace keys or values here; ephemeron fixpoint handles them.
                    self.marks.weak_maps.push(id);
                } else if rec.kind() == Kind::Error && !self.error_stacks.is_empty() {
                    let mut at = 0;
                    while let Some(frame) = self
                        .error_stacks
                        .get(&index)
                        .and_then(|frames| frames.get(at))
                        .copied()
                    {
                        self.mark_script(frame.script);
                        at += 1;
                    }
                } else if rec.kind() == Kind::FinalizationRegistry
                    && let Some(id) = self.slots.get(rec.slots, 0).as_raw()
                {
                    self.trace_registry(id);
                }
                if !self.private_elements.is_empty()
                    && let Some(entries) = self.private_elements.get(&index)
                {
                    let mut pairs = std::mem::take(&mut self.marks.privates);
                    pairs.clear();
                    pairs.extend_from_slice(entries);
                    for &(priv_name, value) in &pairs {
                        self.mark_object(priv_name);
                        if !value.is_number() {
                            self.mark_value(value);
                        }
                    }
                    self.marks.privates = pairs;
                }
            } else if let Some(index) = self.marks.string_work.pop() {
                budget -= 1;
                let (left, right, atom) = self.strings.children(index);
                for child in [left, right, atom] {
                    if child != 0 {
                        self.mark_string(child);
                    }
                }
            } else {
                return false;
            }
        }
    }

    #[inline]
    pub(crate) fn is_weak_key_marked(&self, key: Value) -> bool {
        if let Some(o) = key.as_object() {
            let index = o.index as usize;
            return self
                .objects
                .get(index)
                .is_some_and(|rec| rec.generation() == o.generation && rec.kind_bits() != 0)
                && test(&self.marks.objects, index);
        }
        if let Some(s) = key.as_symbol() {
            let index = s.index as usize;
            // Well-known symbols are permanent and never collected.
            if index > 0 && index <= WELL_KNOWN_SYMBOLS.len() {
                return s.generation == 0;
            }
            return self
                .symbols
                .get(index)
                .is_some_and(|rec| rec.live && rec.generation == s.generation)
                && test(&self.marks.symbols, index);
        }
        false
    }

    /// Whether `value` is marked (true for what is not a heap thing, and
    /// for a stale reference), for the host's weak tracing.
    pub(crate) fn is_value_marked_pub(&self, value: Value) -> bool {
        self.is_value_marked(value)
    }

    #[inline]
    fn is_value_marked(&self, value: Value) -> bool {
        if value.is_number() {
            return true;
        }
        if let Some(o) = value.as_object() {
            let index = o.index as usize;
            match self.objects.get(index) {
                Some(rec) if rec.generation() == o.generation && rec.kind_bits() != 0 => {
                    test(&self.marks.objects, index)
                }
                _ => true,
            }
        } else if let Some(s) = value.as_string() {
            if self.strings.generation_of(s.index as usize) == Some(s.generation) {
                test(&self.marks.strings, s.index as usize)
            } else {
                true
            }
        } else if let Some(s) = value.as_symbol() {
            if self
                .symbols
                .get(s.index as usize)
                .is_some_and(|rec| rec.live && rec.generation == s.generation)
            {
                test(&self.marks.symbols, s.index as usize)
            } else {
                true
            }
        } else if let Some(b) = value.as_bigint() {
            if self
                .bigints
                .get(b.index as usize)
                .is_some_and(|rec| rec.live && rec.generation == b.generation)
            {
                test(&self.marks.bigints, b.index as usize)
            } else {
                true
            }
        } else if let Some((script, _)) = value.as_code() {
            test(&self.marks.scripts, script as usize)
        } else {
            true
        }
    }

    /// Ephemeron fixpoint pass: for every marked `WeakMap`, mark values whose
    /// keys are already marked, draining the normal worklist after each pass
    /// until no new values are discovered. Returns `true` if any new value was
    /// marked (which may have marked new linked scripts).
    pub(crate) fn trace_ephemerons(&mut self) -> bool {
        let mut any_marked = false;
        let mut work = std::mem::take(&mut self.marks.ephemeron_work);
        loop {
            let wm_count = self.marks.weak_maps.len();
            work.clear();
            for i in 0..wm_count {
                let wm_id = self.marks.weak_maps[i];
                let Some(Some(wm)) = self.weak_maps.get(wm_id as usize) else {
                    continue;
                };
                if wm.entries.is_empty() {
                    continue;
                }
                for (&key_bits, &val) in &wm.entries {
                    let key = Value::from_bits(key_bits);
                    if self.is_weak_key_marked(key) && !self.is_value_marked(val) {
                        work.push(val);
                    }
                }
            }
            if work.is_empty() {
                break;
            }
            any_marked = true;
            while let Some(val) = work.pop() {
                self.mark_value(val);
            }
            self.trace();
        }
        self.marks.ephemeron_work = work;
        any_marked
    }

    /// Frees everything unmarked and sets the next collection's trigger.
    pub(crate) fn sweep(&mut self) -> GcStats {
        self.obj_reach = if self.obj_free != 0 {
            self.obj_free as usize
        } else {
            self.objects.len()
        };
        let mut stats = GcStats::default();
        let mut live_objects = 0usize;
        let pages = self.objects.page_count();
        let mut page_live = std::mem::take(&mut self.marks.page_live);
        page_live.clear();
        page_live.resize(pages, 0);
        for (page, live) in page_live.iter_mut().enumerate() {
            let Some((start, end)) = self.objects.page_range(page) else {
                continue;
            };
            for index in start.max(1)..end {
                if self.objects[index].kind_bits() == 0 {
                    continue;
                }
                if test(&self.marks.objects, index) {
                    *live += 1;
                } else {
                    self.free_object(index);
                    stats.objects_freed += 1;
                }
            }
            live_objects += *live as usize;
        }
        self.marks.page_live = page_live;
        let marks = &self.marks.strings;
        stats.strings_freed = self
            .strings
            .sweep(|index| test(marks, index), self.give_back);
        let first_ordinary = super::WELL_KNOWN_SYMBOLS.len() + 1;
        for index in first_ordinary..self.symbols.len() {
            let rec = &mut self.symbols[index];
            if rec.live && !test(&self.marks.symbols, index) {
                rec.live = false;
                rec.registered = false;
                rec.description = Value::UNDEFINED;
                rec.generation = rec.generation.wrapping_add(1);
                self.sym_free.push(index as u32);
            }
        }
        self.collection_bytes = collection::sweep_tables(
            &mut self.maps,
            &mut self.sets,
            &mut self.weak_maps,
            &mut self.weak_sets,
            &self.marks.objects,
            &self.marks.symbols,
        );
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
        let marks = &self.marks.objects;
        self.shapes.protos.retain(|&index, _| test(marks, index as usize));
        self.densify_sparse();

        stats.live_bytes = live_objects * super::OBJECT_BYTES
            + (self.slots.data.len().saturating_sub(self.slots.free_slots)) * 8
            + self.strings.bytes()
            + self.strings.live_records() * super::STRING_BYTES
            + live_bigint_bytes
            + self.private_bytes
            + self.generator_bytes
            + self.collection_bytes
            + self.weak_bytes
            + self.stack_bytes
            + self.intl_bytes
            + self.job_bytes;
        self.since_gc = 0;
        self.threshold = stats.live_bytes.max(1 << 20);
        self.gc_pending = false;
        self.collections += 1;
        if stats.objects_freed > 0 {
            self.trim_objects();
        }
        self.compact_slots();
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
        // The dead shapes at the end of the table are cut off.
        assert!(heap.shapes.len() < shapes_before - 40);
        let shapes_after = heap.shapes.len();
        // Freed shapes and names are reused.
        let o = heap.alloc_object(Kind::Ordinary, root, 0);
        let i = heap.idx(o);
        let key = heap.intern_str("fresh");
        heap.add_property(i, k1, ATTR_DEFAULT, Value::int(1));
        heap.add_property(i, key, ATTR_DEFAULT, Value::int(2));
        assert!(heap.shapes.len() <= shapes_after + 1);
        assert_ne!(heap.objects[i].shape, heap.objects[ik].shape);
        assert_eq!(
            heap.shapes.get(heap.objects[i].shape).parent,
            heap.objects[ik].shape
        );
    }

    #[test]
    fn compaction_moves_blocks_and_keeps_their_values() {
        let mut heap = Heap::new(1 << 30);
        let root = heap.shapes.root(Value::NULL, 0);
        let key = heap.intern_str("v");
        let mut kept = Vec::new();
        for n in 0..20_000 {
            let o = heap.alloc_object(Kind::Ordinary, root, 0);
            let i = heap.idx(o);
            heap.add_property(i, key, ATTR_DEFAULT, Value::int(n));
            let a = heap.alloc_object(Kind::Array, root, 0);
            let ia = heap.idx(a);
            for e in 0..(n % 7) as u32 {
                heap.dense_set(ia, e, Value::int(n + e as i32));
            }
            if n % 97 == 0 {
                kept.push((o, a, n));
            }
        }
        // A large dense block that is mostly empty is cut down.
        let big = heap.alloc_object(Kind::Array, root, 0);
        let ib = heap.idx(big);
        heap.dense_reserve(ib, 4000);
        heap.dense_set(ib, 0, Value::int(-1));
        let before = heap.slots.data.len();
        heap.begin_collection();
        for &(o, a, _) in &kept {
            heap.mark_object(o);
            heap.mark_object(a);
        }
        heap.mark_object(big);
        heap.trace();
        heap.sweep();
        assert!(heap.slots.data.len() < before / 10, "{} of {before}", heap.slots.data.len());
        assert_eq!(heap.slots.free_slots, 0);
        for &(o, a, n) in &kept {
            let i = heap.idx(o);
            assert_eq!(heap.lookup(i, key).map(|p| heap.slot(o, p.0 as usize)), Some(Value::int(n)));
            let ia = heap.idx(a);
            assert_eq!(heap.dense_len(ia), (n % 7) as u32);
            for e in 0..(n % 7) as u32 {
                assert_eq!(heap.dense_get(ia, e), Value::int(n + e as i32));
            }
        }
        assert!(heap.dense_capacity(ib) < 64);
        assert_eq!(heap.dense_get(ib, 0), Value::int(-1));
        // New allocations reuse the store.
        heap.dense_set(ib, 100, Value::int(5));
        assert_eq!(heap.dense_get(ib, 100), Value::int(5));
        assert!(heap.dense_get(ib, 50).is_hole());
        assert_eq!(heap.poison(), None);
    }

    #[test]
    fn weak_map_ephemeron_reclaims_cycles_and_keeps_transitive_chains() {
        let mut heap = Heap::new(1 << 30);
        let root = heap.shapes.root(Value::NULL, 0);
        let back_key = heap.intern_str("back");

        let wm1 = heap.alloc_weak_map(Value::NULL);
        let wm2 = heap.alloc_weak_map(Value::NULL);
        let ws = heap.alloc_weak_set(Value::NULL);
        let id1 = heap.weak_map_id(wm1).unwrap();
        let id2 = heap.weak_map_id(wm2).unwrap();
        let ws_id = heap.weak_set_id(ws).unwrap();

        // 1. Dead key <-> value cycle: nothing external holds `dead_k` or `dead_v`.
        let dead_k = heap.alloc_object(Kind::Ordinary, root, 0);
        let dead_v = heap.alloc_object(Kind::Ordinary, root, 0);
        let idv = heap.idx(dead_v);
        heap.add_property(idv, back_key, ATTR_DEFAULT, Value::object(dead_k));
        heap.weak_map_set(id1, Value::object(dead_k), Value::object(dead_v));
        heap.weak_set_add(ws_id, Value::object(dead_k));

        // 2. Dead non-registered symbol key -> dead value holding that symbol.
        let dead_sym = heap.alloc_symbol(Value::UNDEFINED);
        let dead_sym_val = heap.alloc_object(Kind::Ordinary, root, 0);
        let idsv = heap.idx(dead_sym_val);
        heap.add_property(idsv, back_key, ATTR_DEFAULT, Value::symbol(dead_sym));
        heap.weak_map_set(id1, Value::symbol(dead_sym), Value::object(dead_sym_val));
        heap.weak_set_add(ws_id, Value::symbol(dead_sym));

        // 3. Live transitive chain: k1 -> wm1 -> k2 -> wm2 -> payload.
        let k1 = heap.alloc_object(Kind::Ordinary, root, 0);
        let k2 = heap.alloc_object(Kind::Ordinary, root, 0);
        let payload = heap.alloc_object(Kind::Ordinary, root, 0);
        heap.weak_map_set(id1, Value::object(k1), Value::object(k2));
        heap.weak_map_set(id2, Value::object(k2), Value::object(payload));
        heap.weak_set_add(ws_id, Value::object(k1));

        // 4. Well-known symbol key keeps its value alive even without explicit root.
        let wk_val = heap.alloc_object(Kind::Ordinary, root, 0);
        let wk_sym = super::super::WellKnown::Iterator.symbol();
        heap.weak_map_set(id1, Value::symbol(wk_sym), Value::object(wk_val));

        // Root only wm1, wm2, ws, and k1 (NOT k2, payload, dead_k, dead_v, dead_sym, dead_sym_val, wk_val).
        heap.begin_collection();
        heap.mark_object(wm1);
        heap.mark_object(wm2);
        heap.mark_object(ws);
        heap.mark_object(k1);
        heap.trace();
        heap.trace_ephemerons();
        let stats = heap.sweep();

        // dead_k, dead_v, and dead_sym_val must all be freed!
        assert_eq!(stats.objects_freed, 3);
        assert!(!heap.symbols[dead_sym.index as usize].live);
        assert_eq!(heap.poison(), None);

        // Live transitive chain and well-known symbol value survived.
        assert_eq!(heap.weak_map_get(id1, Value::object(k1)), Some(Value::object(k2)));
        assert_eq!(
            heap.weak_map_get(id2, Value::object(k2)),
            Some(Value::object(payload))
        );
        assert_eq!(
            heap.weak_map_get(id1, Value::symbol(wk_sym)),
            Some(Value::object(wk_val))
        );
        assert!(heap.weak_set_has(ws_id, Value::object(k1)));

        // Dead entries were swept out of WeakMap and WeakSet.
        assert!(!heap.weak_map_has(id1, Value::object(dead_k)));
        assert!(!heap.weak_map_has(id1, Value::symbol(dead_sym)));
        assert!(!heap.weak_set_has(ws_id, Value::object(dead_k)));
        assert!(!heap.weak_set_has(ws_id, Value::symbol(dead_sym)));
        assert_eq!(heap.weak_maps[id1 as usize].as_ref().unwrap().entries.len(), 2);
        assert_eq!(heap.weak_maps[id2 as usize].as_ref().unwrap().entries.len(), 1);
        assert_eq!(heap.weak_sets[ws_id as usize].as_ref().unwrap().entries.len(), 1);
        assert_eq!(heap.poison(), None);
    }
}
