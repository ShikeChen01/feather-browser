//! Shapes (hidden classes): what properties an object has, in what order,
//! with what attributes, in which slots, and its prototype.
//!
//! Shapes form transition trees. A root says "no properties, this
//! prototype, this many internal slots"; each child adds one property.
//! Objects built the same way share a shape and store only their values.
//! Lookup walks from the object's shape to the root.
//!
//! An object that outgrows [`DICT_THRESHOLD`] properties, or loses a
//! property that was not the last one added, or has the attributes of such
//! a property changed, gets a shape of its own in *dictionary mode*: an
//! ordered table with a hash index, mutated in place.
//!
//! Environments use shapes too: the bindings of a scope are the properties
//! of its shape.

use super::{Heap, Key};
use crate::value::Value;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

pub const ATTR_WRITABLE: u8 = 1;
pub const ATTR_ENUMERABLE: u8 = 2;
pub const ATTR_CONFIGURABLE: u8 = 4;
/// The slot holds a reference to a getter and setter pair.
pub(crate) const ATTR_ACCESSOR: u8 = 8;
/// Writable, enumerable, configurable: what assignment creates.
pub const ATTR_DEFAULT: u8 = ATTR_WRITABLE | ATTR_ENUMERABLE | ATTR_CONFIGURABLE;
/// Writable and configurable, not enumerable: built-in methods.
pub const ATTR_HIDDEN: u8 = ATTR_WRITABLE | ATTR_CONFIGURABLE;

/// A shape with this many properties turns into a dictionary when one more
/// is added.
pub(crate) const DICT_THRESHOLD: u32 = 32;

/// Hasher for small integer keys.
#[derive(Default)]
pub(crate) struct IntHasher(u64);

impl Hasher for IntHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    }

    fn write_u32(&mut self, i: u32) {
        self.0 = (self.0 ^ u64::from(i)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }

    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0 ^ i).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        self.0 ^= self.0 >> 29;
    }

    fn write_u8(&mut self, i: u8) {
        self.write_u64(u64::from(i));
    }
}

pub(crate) type IntMap<K, V> = HashMap<K, V, BuildHasherDefault<IntHasher>>;

#[derive(Clone, Copy)]
struct DictEntry {
    /// `Key(0)` marks a removed entry.
    key: Key,
    slot: u32,
    attrs: u8,
}

/// The property table of a dictionary-mode shape.
#[derive(Default)]
pub(crate) struct Dict {
    /// In insertion order, with tombstones.
    entries: Vec<DictEntry>,
    index: IntMap<u32, u32>,
    /// Slots in use or on `free_slots`, internal slots included.
    slots: u32,
    free_slots: Vec<u32>,
}

enum Children {
    None,
    One(u64, u32),
    Many(IntMap<u64, u32>),
}

#[inline]
fn transition(key: Key, attrs: u8) -> u64 {
    (u64::from(key.0) << 8) | u64::from(attrs)
}

pub(crate) struct Shape {
    /// 0 for a root or a dictionary.
    pub(crate) parent: u32,
    /// The property this shape adds to its parent.
    pub(crate) key: Key,
    pub(crate) slot: u32,
    pub(crate) attrs: u8,
    /// Internal slots before the first property.
    pub(crate) reserved: u8,
    pub(crate) live: bool,
    /// Number of properties (not for dictionaries).
    pub(crate) count: u32,
    pub(crate) proto: Value,
    children: Children,
    pub(crate) dict: Option<Box<Dict>>,
}

pub(crate) struct ShapeTable {
    shapes: Vec<Shape>,
    free: Vec<u32>,
    roots: IntMap<(u64, u8), u32>,
    /// What `lookup` found for a (transition shape, key) pair, hits and
    /// misses: `(shape << 32 | key, slot << 16 | attrs << 8 | found << 1 | 1)`.
    /// A transition shape never changes while it lives, so entries stay
    /// true until the shape is freed; `sweep` empties the cache when it
    /// frees any. Dictionaries are not cached.
    cache: Box<[std::cell::Cell<(u64, u64)>]>,
    /// The inline caches of the interpreter (`vm::ic`) hold shape ids and
    /// the indices of prototype objects; they are good while this is the
    /// number they were filled under. Changed when a sweep frees shapes
    /// (their ids are used again), when a dictionary-mode object loses a
    /// property or one of its properties changes attributes (its shape id
    /// stays), when any object's prototype is set, and when a prototype
    /// gains an accessor or a read-only property (which an assignment to
    /// an object inheriting from it must not pass by). Never 0, which a
    /// new cache holds.
    pub(crate) ic_epoch: u32,
    /// Indices of the objects that are, or were, the prototype of some
    /// shape (`root`, `new_dict`, `set_prototype`); dead ones are dropped
    /// at each collection.
    pub(crate) protos: IntMap<u32, ()>,
}

/// Entries of the lookup cache (16 bytes each).
const LOOKUP_CACHE: usize = 1024;

#[inline]
fn cache_index(id: u32, key: Key) -> usize {
    let h = id.wrapping_mul(0x9e37_79b1) ^ key.0.wrapping_mul(0x85eb_ca77);
    (h >> 22) as usize & (LOOKUP_CACHE - 1)
}

impl ShapeTable {
    pub(crate) fn new() -> ShapeTable {
        let mut table = ShapeTable {
            shapes: Vec::new(),
            free: Vec::new(),
            roots: IntMap::default(),
            cache: (0..LOOKUP_CACHE).map(|_| std::cell::Cell::new((0, 0))).collect(),
            ic_epoch: 1,
            protos: IntMap::default(),
        };
        // Shape 0 is "no shape".
        table.shapes.push(Shape {
            parent: 0,
            key: Key(0),
            slot: 0,
            attrs: 0,
            reserved: 0,
            live: true,
            count: 0,
            proto: Value::NULL,
            children: Children::None,
            dict: None,
        });
        table
    }

    pub(crate) fn len(&self) -> usize {
        self.shapes.len()
    }

    #[inline]
    pub(crate) fn get(&self, id: u32) -> &Shape {
        match self.shapes.get(id as usize) {
            Some(shape) => shape,
            None => &self.shapes[0],
        }
    }

    fn push(&mut self, shape: Shape) -> u32 {
        if let Some(id) = self.free.pop() {
            self.shapes[id as usize] = shape;
            return id;
        }
        self.shapes.push(shape);
        (self.shapes.len() - 1) as u32
    }

    /// The empty shape with the given prototype (an object or null) and
    /// number of internal slots.
    pub(crate) fn root(&mut self, proto: Value, reserved: u8) -> u32 {
        if let Some(&id) = self.roots.get(&(proto.bits(), reserved)) {
            return id;
        }
        self.note_proto(proto);
        let id = self.push(Shape {
            parent: 0,
            key: Key(0),
            slot: 0,
            attrs: 0,
            reserved,
            live: true,
            count: 0,
            proto,
            children: Children::None,
            dict: None,
        });
        self.roots.insert((proto.bits(), reserved), id);
        id
    }

    /// Remembers that `proto` is a prototype (`protos`).
    pub(crate) fn note_proto(&mut self, proto: Value) {
        if let Some(o) = proto.as_object() {
            self.protos.insert(o.index, ());
        }
    }

    /// Makes every inline cache miss once (`ic_epoch`).
    #[inline]
    pub(crate) fn bump_ic(&mut self) {
        self.ic_epoch = self.ic_epoch.wrapping_add(1).max(1);
    }

    #[inline]
    pub(crate) fn proto(&self, id: u32) -> Value {
        self.get(id).proto
    }

    #[inline]
    pub(crate) fn is_dict(&self, id: u32) -> bool {
        self.get(id).dict.is_some()
    }

    /// Whether transition shape `child` is `parent` with `key` added.
    pub(crate) fn is_child(&self, parent: u32, child: u32, key: Key) -> bool {
        let shape = self.get(child);
        child != 0 && shape.dict.is_none() && shape.parent == parent && shape.key == key
    }

    /// Slot and attributes of the property `key`.
    #[inline]
    pub(crate) fn lookup(&self, id: u32, key: Key) -> Option<(u32, u8)> {
        let mut shape = self.get(id);
        if let Some(dict) = &shape.dict {
            let entry = dict.entries.get(*dict.index.get(&key.0)? as usize)?;
            return Some((entry.slot, entry.attrs));
        }
        if shape.count < 4 {
            // Short enough to walk.
            while shape.count != 0 {
                if shape.key == key {
                    return Some((shape.slot, shape.attrs));
                }
                shape = self.get(shape.parent);
            }
            return None;
        }
        let tag = (u64::from(id) << 32) | u64::from(key.0);
        let cell = &self.cache[cache_index(id, key)];
        let (have, found) = cell.get();
        if have == tag && found & 1 != 0 {
            return (found & 2 != 0).then_some(((found >> 16) as u32, (found >> 8) as u8));
        }
        let mut result = None;
        while shape.count != 0 {
            if shape.key == key {
                result = Some((shape.slot, shape.attrs));
                break;
            }
            shape = self.get(shape.parent);
        }
        let word = match result {
            Some((slot, attrs)) => (u64::from(slot) << 16) | (u64::from(attrs) << 8) | 3,
            None => 1,
        };
        cell.set((tag, word));
        result
    }

    /// Number of slots an object of this shape uses.
    #[inline]
    pub(crate) fn slot_count(&self, id: u32) -> u32 {
        let shape = self.get(id);
        match &shape.dict {
            Some(dict) => dict.slots,
            None => u32::from(shape.reserved) + shape.count,
        }
    }

    fn child(&self, id: u32, key: Key, attrs: u8) -> Option<u32> {
        let t = transition(key, attrs);
        match &self.get(id).children {
            Children::None => None,
            Children::One(have, child) => (*have == t).then_some(*child),
            Children::Many(map) => map.get(&t).copied(),
        }
    }

    /// The shape `id` plus one property, which `id` must not have. Not for
    /// dictionaries. The property's slot is `slot_count(id)`.
    pub(crate) fn add(&mut self, id: u32, key: Key, attrs: u8) -> u32 {
        if let Some(child) = self.child(id, key, attrs) {
            return child;
        }
        let parent = self.get(id);
        let shape = Shape {
            parent: id,
            key,
            slot: u32::from(parent.reserved) + parent.count,
            attrs,
            reserved: parent.reserved,
            live: true,
            count: parent.count + 1,
            proto: parent.proto,
            children: Children::None,
            dict: None,
        };
        let child = self.push(shape);
        let t = transition(key, attrs);
        let parent = &mut self.shapes[id as usize];
        match &mut parent.children {
            Children::None => parent.children = Children::One(t, child),
            Children::One(have, other) => {
                let mut map = IntMap::default();
                map.insert(*have, *other);
                map.insert(t, child);
                parent.children = Children::Many(map);
            }
            Children::Many(map) => {
                map.insert(t, child);
            }
        }
        child
    }

    /// The properties in the order they were added: key, slot, attributes.
    pub(crate) fn properties(&self, id: u32, out: &mut Vec<(Key, u32, u8)>) {
        let start = out.len();
        let mut shape = self.get(id);
        if let Some(dict) = &shape.dict {
            out.extend(
                dict.entries
                    .iter()
                    .filter(|e| e.key.0 != 0)
                    .map(|e| (e.key, e.slot, e.attrs)),
            );
            return;
        }
        while shape.count != 0 {
            out.push((shape.key, shape.slot, shape.attrs));
            shape = self.get(shape.parent);
        }
        out[start..].reverse();
    }

    /// A dictionary-mode copy of `id`, owned by one object.
    pub(crate) fn make_dict(&mut self, id: u32) -> u32 {
        let mut props = Vec::new();
        self.properties(id, &mut props);
        let source = self.get(id);
        let (proto, reserved) = (source.proto, source.reserved);
        let mut dict = Dict {
            entries: Vec::with_capacity(props.len() + 1),
            index: IntMap::default(),
            slots: self.slot_count(id),
            free_slots: Vec::new(),
        };
        if let Some(old) = &source.dict {
            dict.free_slots = old.free_slots.clone();
        }
        for (key, slot, attrs) in props {
            dict.index.insert(key.0, dict.entries.len() as u32);
            dict.entries.push(DictEntry { key, slot, attrs });
        }
        self.push(Shape {
            parent: 0,
            key: Key(0),
            slot: 0,
            attrs: 0,
            reserved,
            live: true,
            count: 0,
            proto,
            children: Children::None,
            dict: Some(Box::new(dict)),
        })
    }

    /// An empty dictionary-mode shape.
    pub(crate) fn new_dict(&mut self, proto: Value, reserved: u8) -> u32 {
        self.note_proto(proto);
        self.push(Shape {
            parent: 0,
            key: Key(0),
            slot: 0,
            attrs: 0,
            reserved,
            live: true,
            count: 0,
            proto,
            children: Children::None,
            dict: Some(Box::new(Dict {
                slots: u32::from(reserved),
                ..Dict::default()
            })),
        })
    }

    fn dict_mut(&mut self, id: u32) -> Option<&mut Dict> {
        self.shapes.get_mut(id as usize)?.dict.as_deref_mut()
    }

    /// Adds a property to a dictionary; returns its slot.
    fn dict_add(&mut self, id: u32, key: Key, attrs: u8) -> u32 {
        let Some(dict) = self.dict_mut(id) else {
            return 0;
        };
        let slot = dict.free_slots.pop().unwrap_or_else(|| {
            dict.slots += 1;
            dict.slots - 1
        });
        dict.index.insert(key.0, dict.entries.len() as u32);
        dict.entries.push(DictEntry { key, slot, attrs });
        slot
    }

    /// Removes a property from a dictionary; returns its slot.
    fn dict_remove(&mut self, id: u32, key: Key) -> Option<u32> {
        let dict = self.dict_mut(id)?;
        let at = dict.index.remove(&key.0)? as usize;
        let slot = dict.entries.get(at)?.slot;
        dict.entries[at].key = Key(0);
        dict.free_slots.push(slot);
        // Squeeze the tombstones out when they are the majority.
        if dict.entries.len() > 16 && dict.index.len() * 2 < dict.entries.len() {
            dict.entries.retain(|e| e.key.0 != 0);
            for (at, entry) in dict.entries.iter().enumerate() {
                dict.index.insert(entry.key.0, at as u32);
            }
        }
        Some(slot)
    }

    fn dict_set_attrs(&mut self, id: u32, key: Key, attrs: u8) {
        if let Some(dict) = self.dict_mut(id)
            && let Some(&at) = dict.index.get(&key.0)
            && let Some(entry) = dict.entries.get_mut(at as usize)
        {
            entry.attrs = attrs;
        }
    }

    // ----- collection -----

    /// Frees the shapes `is_marked` rejects and unlinks them from the tree.
    pub(crate) fn sweep(&mut self, is_marked: impl Fn(usize) -> bool) -> usize {
        let mut freed = 0;
        for id in 1..self.shapes.len() {
            if !self.shapes[id].live {
                continue;
            }
            if is_marked(id) {
                let shape = &mut self.shapes[id];
                match &mut shape.children {
                    Children::None => {}
                    Children::One(_, child) => {
                        if !is_marked(*child as usize) {
                            shape.children = Children::None;
                        }
                    }
                    Children::Many(map) => {
                        map.retain(|_, child| is_marked(*child as usize));
                        if map.is_empty() {
                            shape.children = Children::None;
                        }
                    }
                }
            } else {
                let shape = &mut self.shapes[id];
                shape.live = false;
                shape.children = Children::None;
                shape.dict = None;
                shape.proto = Value::NULL;
                shape.count = 0;
                self.free.push(id as u32);
                freed += 1;
            }
        }
        self.roots.retain(|_, id| is_marked(*id as usize));
        if freed > 0 {
            self.bump_ic();
            for cell in self.cache.iter() {
                cell.set((0, 0));
            }
            // Cut dead shapes off the end, and reuse the lowest ids first.
            let mut end = self.shapes.len();
            while end > 1 && !self.shapes[end - 1].live {
                end -= 1;
            }
            self.shapes.truncate(end);
            super::string::shrink_vec(&mut self.shapes);
            self.free.clear();
            for id in (1..end).rev() {
                if !self.shapes[id].live {
                    self.free.push(id as u32);
                }
            }
            super::string::shrink_vec(&mut self.free);
        }
        freed
    }
}

impl Heap {
    /// Forgets every remembered global lookup.
    #[inline]
    pub(crate) fn bump_epoch(&mut self) {
        if self.epoch != 0 {
            self.epoch = self.epoch.wrapping_add(1);
        }
    }

    /// Slot and attributes of the own property `key` of the record at `i`.
    #[inline]
    pub(crate) fn lookup(&self, i: usize, key: Key) -> Option<(u32, u8)> {
        self.shapes.lookup(self.objects[i].shape, key)
    }

    /// [[Prototype]] of the record at `i`: an object or null.
    #[inline]
    pub(crate) fn prototype(&self, i: usize) -> Value {
        self.shapes.proto(self.objects[i].shape)
    }

    /// Adds the property `key`, which the record at `i` must not have.
    pub(crate) fn add_property(&mut self, i: usize, key: Key, attrs: u8, value: Value) {
        if i == 0 {
            return;
        }
        if self.objects[i].kind() == super::Kind::Env {
            self.bump_epoch();
        }
        if (attrs & ATTR_ACCESSOR != 0 || attrs & ATTR_WRITABLE == 0)
            && self.shapes.protos.contains_key(&(i as u32))
        {
            self.shapes.bump_ic();
        }
        let shape = self.objects[i].shape;
        let slot = if self.shapes.is_dict(shape) {
            self.shapes.dict_add(shape, key, attrs)
        } else if self.shapes.get(shape).count >= DICT_THRESHOLD {
            let dict = self.shapes.make_dict(shape);
            self.charge(64 + self.shapes.get(shape).count as usize * 24);
            self.objects[i].shape = dict;
            self.shapes.dict_add(dict, key, attrs)
        } else {
            let before = self.shapes.len();
            let child = self.shapes.add(shape, key, attrs);
            if self.shapes.len() != before {
                self.charge(super::SHAPE_BYTES);
            }
            self.objects[i].shape = child;
            self.shapes.get(child).slot
        };
        if self.marking {
            self.shade_key(key);
            self.shade_shape(self.objects[i].shape);
        }
        self.set_slot_at(i, slot as usize, value);
    }

    /// Gives the record at `i` a dictionary-mode shape of its own.
    pub(crate) fn make_dictionary(&mut self, i: usize) {
        if i == 0 {
            return;
        }
        let shape = self.objects[i].shape;
        if !self.shapes.is_dict(shape) {
            self.objects[i].shape = self.shapes.make_dict(shape);
            self.shade_shape(self.objects[i].shape);
            self.charge(64 + self.shapes.get(shape).count as usize * 24);
        }
    }

    /// Removes the own property `key` of the record at `i`, if present.
    pub(crate) fn remove_property(&mut self, i: usize, key: Key) {
        if i == 0 {
            return;
        }
        let shape = self.objects[i].shape;
        let Some((slot, _)) = self.shapes.lookup(shape, key) else {
            return;
        };
        self.bump_epoch();
        if self.shapes.is_dict(shape) {
            // In place: the shape id stays (`ShapeTable::ic_epoch`).
            self.shapes.bump_ic();
        }
        if !self.shapes.is_dict(shape) {
            let last = self.shapes.get(shape);
            if last.key == key {
                // The last property added: step back to the parent.
                self.objects[i].shape = last.parent;
                self.shade_shape(last.parent);
                self.set_slot_at(i, slot as usize, Value::UNDEFINED);
                return;
            }
            self.make_dictionary(i);
        }
        let shape = self.objects[i].shape;
        if let Some(slot) = self.shapes.dict_remove(shape, key) {
            self.set_slot_at(i, slot as usize, Value::UNDEFINED);
        }
    }

    /// Changes the attributes of the own property `key` of the record at
    /// `i`; its value stays in the same slot.
    pub(crate) fn set_property_attrs(&mut self, i: usize, key: Key, attrs: u8) {
        if i == 0 {
            return;
        }
        let shape = self.objects[i].shape;
        let Some((_, old)) = self.shapes.lookup(shape, key) else {
            return;
        };
        if old == attrs {
            return;
        }
        self.bump_epoch();
        if self.shapes.is_dict(shape) {
            self.shapes.bump_ic();
        }
        if !self.shapes.is_dict(shape) {
            let last = self.shapes.get(shape);
            if last.key == key {
                // The last property added: take the sibling transition.
                let parent = last.parent;
                self.objects[i].shape = self.shapes.add(parent, key, attrs);
                self.shade_shape(self.objects[i].shape);
                return;
            }
            self.make_dictionary(i);
        }
        let shape = self.objects[i].shape;
        self.shapes.dict_set_attrs(shape, key, attrs);
    }

    /// Sets [[Prototype]] of the record at `i` (an object or null). The
    /// caller has done the checks of OrdinarySetPrototypeOf.
    pub(crate) fn set_prototype(&mut self, i: usize, proto: Value) {
        if i == 0 {
            return;
        }
        let shape = self.objects[i].shape;
        if self.shapes.proto(shape) == proto {
            return;
        }
        self.shapes.bump_ic();
        self.shapes.note_proto(proto);
        if self.shapes.is_dict(shape) {
            self.shapes.shapes[shape as usize].proto = proto;
            self.shade(proto);
            return;
        }
        // Replay the properties from the root of the new prototype.
        let mut props = Vec::new();
        self.shapes.properties(shape, &mut props);
        let reserved = self.shapes.get(shape).reserved;
        let mut next = self.shapes.root(proto, reserved);
        for (key, _, attrs) in props {
            next = self.shapes.add(next, key, attrs);
        }
        self.objects[i].shape = next;
        self.shade_shape(next);
    }

    /// The own string and symbol keys of the record at `i`, in the order
    /// they were added, with slot and attributes.
    pub(crate) fn own_properties(&self, i: usize, out: &mut Vec<(Key, u32, u8)>) {
        self.shapes.properties(self.objects[i].shape, out);
    }
}

#[cfg(test)]
mod tests {
    use super::super::Kind;
    use super::*;

    #[test]
    fn objects_built_alike_share_a_shape() {
        let mut heap = Heap::new(1 << 30);
        let (x, y, z) = (
            heap.intern_str("x"),
            heap.intern_str("y"),
            heap.intern_str("z"),
        );
        let root = heap.shapes.root(Value::NULL, 0);
        let a = heap.alloc_object(Kind::Ordinary, root, 0);
        let b = heap.alloc_object(Kind::Ordinary, root, 0);
        let (ia, ib) = (heap.idx(a), heap.idx(b));
        for i in [ia, ib] {
            heap.add_property(i, x, ATTR_DEFAULT, Value::int(1));
            heap.add_property(i, y, ATTR_DEFAULT, Value::int(2));
        }
        assert_eq!(heap.objects[ia].shape, heap.objects[ib].shape);
        assert_eq!(heap.lookup(ia, y), Some((1, ATTR_DEFAULT)));
        assert_eq!(heap.lookup(ia, z), None);
        heap.add_property(ib, z, ATTR_HIDDEN, Value::int(3));
        assert_ne!(heap.objects[ia].shape, heap.objects[ib].shape);
        assert_eq!(heap.slot(b, 2), Value::int(3));
        let mut props = Vec::new();
        heap.own_properties(ib, &mut props);
        assert_eq!(
            props,
            vec![
                (x, 0, ATTR_DEFAULT),
                (y, 1, ATTR_DEFAULT),
                (z, 2, ATTR_HIDDEN)
            ]
        );
        // Deleting the last property steps back and shares again.
        heap.remove_property(ib, z);
        assert_eq!(heap.objects[ia].shape, heap.objects[ib].shape);
        // Deleting another one makes a dictionary; values stay put.
        heap.remove_property(ib, x);
        assert!(heap.shapes.is_dict(heap.objects[ib].shape));
        assert_eq!(heap.lookup(ib, x), None);
        assert_eq!(heap.lookup(ib, y), Some((1, ATTR_DEFAULT)));
        assert_eq!(heap.slot(b, 1), Value::int(2));
        // The freed slot is reused.
        heap.add_property(ib, z, ATTR_DEFAULT, Value::int(9));
        assert_eq!(heap.lookup(ib, z), Some((0, ATTR_DEFAULT)));
        props.clear();
        heap.own_properties(ib, &mut props);
        assert_eq!(props, vec![(y, 1, ATTR_DEFAULT), (z, 0, ATTR_DEFAULT)]);
        assert_eq!(heap.lookup(ia, x), Some((0, ATTR_DEFAULT)));
    }

    #[test]
    fn many_properties_become_a_dictionary() {
        let mut heap = Heap::new(1 << 30);
        let root = heap.shapes.root(Value::NULL, 2);
        let o = heap.alloc_object(Kind::Ordinary, root, 2);
        let i = heap.idx(o);
        let keys: Vec<Key> = (0..200)
            .map(|n| heap.intern_str(&format!("p{n}")))
            .collect();
        for (n, key) in keys.iter().enumerate() {
            heap.add_property(i, *key, ATTR_DEFAULT, Value::int(n as i32));
        }
        assert!(heap.shapes.is_dict(heap.objects[i].shape));
        for (n, key) in keys.iter().enumerate() {
            let (slot, attrs) = heap.lookup(i, *key).unwrap();
            assert_eq!(attrs, ATTR_DEFAULT);
            // Two internal slots come first.
            assert_eq!(slot as usize, n + 2);
            assert_eq!(heap.slot(o, slot as usize), Value::int(n as i32));
        }
        for key in keys.iter().step_by(2) {
            heap.remove_property(i, *key);
        }
        let mut props = Vec::new();
        heap.own_properties(i, &mut props);
        assert_eq!(props.len(), 100);
        assert_eq!(props[0].0, keys[1]);
        assert_eq!(props[99].0, keys[199]);
        // The freed slots stay with the object, for the next properties.
        assert_eq!(heap.shapes.slot_count(heap.objects[i].shape), 202);
    }

    #[test]
    fn attributes_and_prototypes() {
        let mut heap = Heap::new(1 << 30);
        let (x, y) = (heap.intern_str("x"), heap.intern_str("y"));
        let root = heap.shapes.root(Value::NULL, 0);
        let proto = heap.alloc_object(Kind::Ordinary, root, 0);
        let o = heap.alloc_object(Kind::Ordinary, root, 0);
        let i = heap.idx(o);
        heap.add_property(i, x, ATTR_DEFAULT, Value::int(1));
        heap.add_property(i, y, ATTR_DEFAULT, Value::int(2));
        heap.set_property_attrs(i, y, ATTR_WRITABLE);
        assert!(!heap.shapes.is_dict(heap.objects[i].shape));
        assert_eq!(heap.lookup(i, y), Some((1, ATTR_WRITABLE)));
        heap.set_prototype(i, Value::object(proto));
        assert_eq!(heap.prototype(i), Value::object(proto));
        assert_eq!(heap.lookup(i, x), Some((0, ATTR_DEFAULT)));
        assert_eq!(heap.lookup(i, y), Some((1, ATTR_WRITABLE)));
        assert_eq!(heap.slot(o, 1), Value::int(2));
        heap.set_property_attrs(i, x, 0);
        assert!(heap.shapes.is_dict(heap.objects[i].shape));
        assert_eq!(heap.lookup(i, x), Some((0, 0)));
        heap.set_prototype(i, Value::NULL);
        assert_eq!(heap.prototype(i), Value::NULL);
        assert_eq!(heap.lookup(i, y), Some((1, ATTR_WRITABLE)));
    }
}
