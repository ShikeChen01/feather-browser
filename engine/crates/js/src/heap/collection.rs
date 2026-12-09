//! Heap backing storage for `Map`, `Set`, `WeakMap`, and `WeakSet`.
//!
//! `Map` and `Set` store entries in insertion order (`entries`) with `Value::HOLE`
//! tombstones and a power-of-two open-addressing hash index (`buckets`). Active
//! iterators and `forEach` loops track index cursors that are remapped in place
//! whenever tombstones are compacted or the collection is cleared, giving exact
//! ECMA-262 live insertion-order semantics with O(1) amortized time and memory.
//!
//! `WeakMap` and `WeakSet` store entries keyed by canonical `Value` bits of
//! weakly-held keys (objects and non-registered symbols). They are traced via
//! ephemeron fixpoint marking in `heap::gc` and pruned during sweep.

use super::shape::{IntHasher, IntMap};
use super::string::StringTable;
use super::{BigRec, Heap, Kind, WELL_KNOWN_SYMBOLS};
use crate::value::{ObjRef, Value};
use std::cell::Cell;
use std::collections::HashSet;
use std::hash::{BuildHasherDefault, Hash, Hasher};

pub(crate) type IntSet<K> = HashSet<K, BuildHasherDefault<IntHasher>>;

const BUCKET_EMPTY: u32 = 0;
const BUCKET_DELETED: u32 = u32::MAX;

const MAP_BASE_BYTES: usize = 64;
const SET_BASE_BYTES: usize = 64;
const WEAK_MAP_BASE_BYTES: usize = 48;
const WEAK_SET_BASE_BYTES: usize = 48;

/// 24.5.1 `CanonicalizeKeyedCollectionKey ( key )` plus numeric normalisation:
/// `-0` becomes `+0` (`Value::int(0)`), every `NaN` becomes `Value::NAN`, and
/// any double representing an `i32` becomes `Value::int(i)`.
///
/// After canonicalisation, two numbers are `SameValueZero`-equal iff their
/// `Value::bits()` are identical.
#[inline]
pub(crate) fn canonicalize_key(value: Value) -> Value {
    if let Some(n) = value.as_number() {
        if n == 0.0 {
            return Value::int(0);
        }
        return Value::number(n);
    }
    value
}

#[inline]
fn mix64(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// Computes a `SameValueZero`-compatible hash for a canonicalised `Value`.
fn hash_key(
    strings: &mut StringTable,
    bigints: &[BigRec],
    poison: &Cell<Option<&'static str>>,
    key: Value,
) -> u64 {
    if let Some(s) = key.as_string() {
        let index = strings.check(s, poison);
        let h = strings.hash(index);
        return mix64(u64::from(h) | (1u64 << 32));
    }
    if let Some(b) = key.as_bigint() {
        let bi = match bigints.get(b.index as usize) {
            Some(rec) if rec.live && rec.generation == b.generation => &rec.value,
            _ => {
                if poison.get().is_none() {
                    poison.set(Some("internal error: stale bigint reference"));
                }
                &bigints[0].value
            }
        };
        let mut hasher = IntHasher::default();
        bi.hash(&mut hasher);
        return mix64(hasher.finish() ^ 0x517c_c1b7_2722_0a95);
    }
    mix64(key.bits())
}

/// `SameValueZero` equality for two canonicalised keys.
fn keys_equal(
    strings: &mut StringTable,
    bigints: &[BigRec],
    poison: &Cell<Option<&'static str>>,
    a: Value,
    b: Value,
) -> bool {
    if a.bits() == b.bits() {
        return true;
    }
    if let (Some(sa), Some(sb)) = (a.as_string(), b.as_string()) {
        let ia = strings.check(sa, poison);
        let ib = strings.check(sb, poison);
        return strings.equals(ia, ib);
    }
    if let (Some(ba), Some(bb)) = (a.as_bigint(), b.as_bigint()) {
        let ra = match bigints.get(ba.index as usize) {
            Some(rec) if rec.live && rec.generation == ba.generation => &rec.value,
            _ => {
                if poison.get().is_none() {
                    poison.set(Some("internal error: stale bigint reference"));
                }
                &bigints[0].value
            }
        };
        let rb = match bigints.get(bb.index as usize) {
            Some(rec) if rec.live && rec.generation == bb.generation => &rec.value,
            _ => {
                if poison.get().is_none() {
                    poison.set(Some("internal error: stale bigint reference"));
                }
                &bigints[0].value
            }
        };
        return ra == rb;
    }
    false
}

/// One slot in a `Map`'s insertion-order table. `key == Value::HOLE` marks a
/// deleted entry (tombstone).
#[derive(Clone, Copy)]
pub(crate) struct MapEntry {
    pub key: Value,
    pub value: Value,
}

pub(crate) struct MapData {
    /// Owning `Kind::Map` object, used to validate weak iterator back-links.
    pub owner: ObjRef,
    pub entries: Vec<MapEntry>,
    pub live: usize,
    pub buckets: Vec<u32>,
    pub bucket_used: usize,
    /// Weak back-references to active `Kind::MapIterator` objects (not traced by GC).
    pub iterators: Vec<ObjRef>,
    /// Cursor stack for active synchronous `forEach` invocations.
    pub foreach_cursors: Vec<u32>,
}

impl MapData {
    fn new(owner: ObjRef) -> MapData {
        MapData {
            owner,
            entries: Vec::new(),
            live: 0,
            buckets: Vec::new(),
            bucket_used: 0,
            iterators: Vec::new(),
            foreach_cursors: Vec::new(),
        }
    }

    pub(crate) fn approx_bytes(&self) -> usize {
        MAP_BASE_BYTES
            + self.entries.capacity() * 16
            + self.buckets.capacity() * 4
            + self.iterators.capacity() * 8
            + self.foreach_cursors.capacity() * 4
    }
}

pub(crate) struct SetData {
    /// Owning `Kind::Set` object, used to validate weak iterator back-links.
    pub owner: ObjRef,
    pub entries: Vec<Value>,
    pub live: usize,
    pub buckets: Vec<u32>,
    pub bucket_used: usize,
    /// Weak back-references to active `Kind::SetIterator` objects (not traced by GC).
    pub iterators: Vec<ObjRef>,
    /// Cursor stack for active synchronous `forEach` / set-method iterations.
    pub foreach_cursors: Vec<u32>,
}

impl SetData {
    fn new(owner: ObjRef) -> SetData {
        SetData {
            owner,
            entries: Vec::new(),
            live: 0,
            buckets: Vec::new(),
            bucket_used: 0,
            iterators: Vec::new(),
            foreach_cursors: Vec::new(),
        }
    }

    pub(crate) fn approx_bytes(&self) -> usize {
        SET_BASE_BYTES
            + self.entries.capacity() * 8
            + self.buckets.capacity() * 4
            + self.iterators.capacity() * 8
            + self.foreach_cursors.capacity() * 4
    }
}

pub(crate) struct WeakMapData {
    pub entries: IntMap<u64, Value>,
}

impl WeakMapData {
    fn new() -> WeakMapData {
        WeakMapData {
            entries: IntMap::default(),
        }
    }

    pub(crate) fn approx_bytes(&self) -> usize {
        WEAK_MAP_BASE_BYTES + self.entries.capacity() * 24
    }
}

pub(crate) struct WeakSetData {
    pub entries: IntSet<u64>,
}

impl WeakSetData {
    fn new() -> WeakSetData {
        WeakSetData {
            entries: IntSet::default(),
        }
    }

    pub(crate) fn approx_bytes(&self) -> usize {
        WEAK_SET_BASE_BYTES + self.entries.capacity() * 16
    }
}

#[derive(Clone, Copy)]
enum CursorTarget {
    ForEach(usize),
    Iter(ObjRef),
}

/// Computes the bucket table size (power of two >= 8) for `live` entries, or 0
/// if empty.
#[inline]
fn target_bucket_len(live: usize) -> usize {
    if live == 0 {
        0
    } else {
        live.saturating_mul(2)
            .max(4)
            .checked_next_power_of_two()
            .unwrap_or(1 << 30)
            .max(8)
    }
}

impl Heap {
    #[inline]
    fn adjust_collection_bytes(&mut self, old: usize, new: usize) {
        if new >= old {
            let delta = new - old;
            if delta > 0 {
                self.collection_bytes += delta;
                self.charge(delta);
            }
        } else {
            self.collection_bytes = self.collection_bytes.saturating_sub(old - new);
        }
    }

    /// 7.2.12 `CanBeHeldWeakly ( v )`: true for Objects and non-registered Symbols
    /// (including well-known symbols, which are not in the GlobalSymbolRegistry).
    #[inline]
    pub(crate) fn can_be_held_weakly(&self, value: Value) -> bool {
        if value.is_object() {
            return true;
        }
        if let Some(sym) = value.as_symbol() {
            return self
                .symbols
                .get(sym.index as usize)
                .is_some_and(|rec| rec.live && rec.generation == sym.generation && !rec.registered);
        }
        false
    }

    // ===== Map =====

    pub(crate) fn alloc_map(&mut self, proto: Value) -> ObjRef {
        let shape = self.shapes.root(proto, 1);
        if !self.may_grow(MAP_BASE_BYTES) {
            return ObjRef::new(0, 0);
        }
        let obj = self.alloc_object(Kind::Map, shape, 1);
        if obj.index == 0 {
            return obj;
        }
        let data = MapData::new(obj);
        let id = if let Some(id) = self.maps_free.pop() {
            self.maps[id as usize] = Some(data);
            id
        } else {
            if self.maps.len() >= u32::MAX as usize || self.maps.try_reserve(1).is_err() {
                self.set_poison("out of memory");
                return ObjRef::new(0, 0);
            }
            let id = self.maps.len() as u32;
            self.maps.push(Some(data));
            id
        };
        self.collection_bytes += MAP_BASE_BYTES;
        self.charge(MAP_BASE_BYTES);
        self.set_slot(obj, 0, Value::raw(id));
        obj
    }

    #[inline]
    pub(crate) fn map_id(&self, obj: ObjRef) -> Option<u32> {
        let i = self.idx(obj);
        if self.objects[i].kind() != Kind::Map {
            return None;
        }
        self.slots.get(self.objects[i].slots, 0).as_raw()
    }

    #[inline]
    pub(crate) fn map_size(&self, id: u32) -> usize {
        self.maps
            .get(id as usize)
            .and_then(|o| o.as_ref())
            .map_or(0, |m| m.live)
    }

    fn map_find(
        m: &MapData,
        strings: &mut StringTable,
        bigints: &[BigRec],
        poison: &Cell<Option<&'static str>>,
        key: Value,
        hash: u64,
    ) -> Option<(usize, usize)> {
        if m.buckets.is_empty() {
            return None;
        }
        let mask = m.buckets.len() - 1;
        let mut slot = (hash as usize) & mask;
        loop {
            let b = m.buckets[slot];
            if b == BUCKET_EMPTY {
                return None;
            }
            if b != BUCKET_DELETED {
                let idx = (b - 1) as usize;
                if keys_equal(strings, bigints, poison, m.entries[idx].key, key) {
                    return Some((slot, idx));
                }
            }
            slot = (slot + 1) & mask;
        }
    }

    pub(crate) fn map_get(&mut self, id: u32, key: Value) -> Option<Value> {
        let key = canonicalize_key(key);
        let hash = hash_key(&mut self.strings, &self.bigints, &self.poison, key);
        let Some(Some(m)) = self.maps.get(id as usize) else {
            return None;
        };
        let (_, idx) = Self::map_find(m, &mut self.strings, &self.bigints, &self.poison, key, hash)?;
        Some(m.entries[idx].value)
    }

    pub(crate) fn map_has(&mut self, id: u32, key: Value) -> bool {
        self.map_get(id, key).is_some()
    }

    fn map_rehash(&mut self, id: u32, new_cap: usize) -> bool {
        let Some(Some(m)) = self.maps.get(id as usize) else {
            return false;
        };
        let old_bytes = m.approx_bytes();
        let old_cap = m.buckets.capacity();
        if new_cap > old_cap && !self.may_grow((new_cap - old_cap) * 4) {
            return false;
        }
        let mut new_buckets = Vec::new();
        if new_cap > 0 {
            if new_buckets.try_reserve_exact(new_cap).is_err() {
                self.set_poison("out of memory");
                return false;
            }
            new_buckets.resize(new_cap, BUCKET_EMPTY);
        }
        let Some(Some(m)) = self.maps.get_mut(id as usize) else {
            return false;
        };
        if new_cap > 0 {
            let mask = new_cap - 1;
            let mut used = 0usize;
            for (idx, entry) in m.entries.iter().enumerate() {
                if entry.key.is_hole() {
                    continue;
                }
                let h = hash_key(&mut self.strings, &self.bigints, &self.poison, entry.key);
                let mut slot = (h as usize) & mask;
                while new_buckets[slot] != BUCKET_EMPTY {
                    slot = (slot + 1) & mask;
                }
                new_buckets[slot] = (idx + 1) as u32;
                used += 1;
            }
            m.bucket_used = used;
        } else {
            m.bucket_used = 0;
        }
        m.buckets = new_buckets;
        let new_bytes = m.approx_bytes();
        self.adjust_collection_bytes(old_bytes, new_bytes);
        true
    }

    pub(crate) fn map_set(&mut self, id: u32, key: Value, value: Value) {
        self.shade(key);
        self.shade(value);
        let key = canonicalize_key(key);
        let hash = hash_key(&mut self.strings, &self.bigints, &self.poison, key);

        // Probe for existing key or first insertion slot.
        let mut first_deleted: Option<usize> = None;
        let mut empty_slot: usize = 0;
        let need_rehash = {
            let Some(Some(m)) = self.maps.get_mut(id as usize) else {
                return;
            };
            if !m.buckets.is_empty() {
                let mask = m.buckets.len() - 1;
                let mut slot = (hash as usize) & mask;
                loop {
                    let b = m.buckets[slot];
                    if b == BUCKET_EMPTY {
                        empty_slot = slot;
                        break;
                    }
                    if b == BUCKET_DELETED {
                        if first_deleted.is_none() {
                            first_deleted = Some(slot);
                        }
                    } else {
                        let idx = (b - 1) as usize;
                        if keys_equal(&mut self.strings, &self.bigints, &self.poison, m.entries[idx].key, key) {
                            m.entries[idx].value = value;
                            return;
                        }
                    }
                    slot = (slot + 1) & mask;
                }
            }
            m.buckets.is_empty() || (m.bucket_used + 1) * 10 >= m.buckets.len() * 7
        };

        // Check entry vector capacity before growing.
        let (old_bytes, need_entry_grow, entry_grow_bytes, target_buckets, entries_len) = {
            let Some(Some(m)) = self.maps.get(id as usize) else {
                return;
            };
            let need = m.entries.len() == m.entries.capacity();
            let grow = m.entries.capacity().max(4) * 16;
            let new_cap = target_bucket_len(m.live + 1);
            (m.approx_bytes(), need, grow, new_cap, m.entries.len())
        };
        if entries_len >= (u32::MAX as usize - 1) {
            self.set_poison("out of memory");
            return;
        }
        if need_entry_grow && !self.may_grow(entry_grow_bytes) {
            return;
        }
        if need_rehash {
            if !self.map_rehash(id, target_buckets) {
                return;
            }
            let Some(Some(m)) = self.maps.get_mut(id as usize) else {
                return;
            };
            let old_after_rehash = m.approx_bytes();
            if m.entries.len() == m.entries.capacity() && m.entries.try_reserve(1).is_err() {
                self.set_poison("out of memory");
                return;
            }
            let idx = m.entries.len();
            m.entries.push(MapEntry { key, value });
            let mask = m.buckets.len() - 1;
            let mut slot = (hash as usize) & mask;
            while m.buckets[slot] != BUCKET_EMPTY {
                slot = (slot + 1) & mask;
            }
            m.buckets[slot] = (idx + 1) as u32;
            m.live += 1;
            m.bucket_used += 1;
            let new_bytes = m.approx_bytes();
            self.adjust_collection_bytes(old_after_rehash, new_bytes);
            return;
        }

        let Some(Some(m)) = self.maps.get_mut(id as usize) else {
            return;
        };
        if m.entries.len() == m.entries.capacity() && m.entries.try_reserve(1).is_err() {
            self.set_poison("out of memory");
            return;
        }
        let idx = m.entries.len();
        m.entries.push(MapEntry { key, value });
        if let Some(del_slot) = first_deleted {
            m.buckets[del_slot] = (idx + 1) as u32;
        } else {
            m.buckets[empty_slot] = (idx + 1) as u32;
            m.bucket_used += 1;
        }
        m.live += 1;
        let new_bytes = m.approx_bytes();
        self.adjust_collection_bytes(old_bytes, new_bytes);
    }

    pub(crate) fn map_delete(&mut self, id: u32, key: Value) -> bool {
        let key = canonicalize_key(key);
        let hash = hash_key(&mut self.strings, &self.bigints, &self.poison, key);
        let should_compact = {
            let Some(Some(m)) = self.maps.get_mut(id as usize) else {
                return false;
            };
            let Some((slot, idx)) =
                Self::map_find(m, &mut self.strings, &self.bigints, &self.poison, key, hash)
            else {
                return false;
            };
            m.buckets[slot] = BUCKET_DELETED;
            m.entries[idx] = MapEntry {
                key: Value::HOLE,
                value: Value::UNDEFINED,
            };
            m.live -= 1;
            m.entries.len() >= 16 && m.live * 4 < m.entries.len()
        };
        if should_compact {
            self.map_compact(id);
        }
        true
    }

    pub(crate) fn map_clear(&mut self, id: u32) {
        let Some(Some(m)) = self.maps.get_mut(id as usize) else {
            return;
        };
        let old_bytes = m.approx_bytes();
        let owner = Value::object(m.owner);
        if m.entries.capacity() > 64 {
            m.entries = Vec::new();
        } else {
            m.entries.clear();
        }
        if m.buckets.capacity() > 128 {
            m.buckets = Vec::new();
        } else {
            m.buckets.fill(BUCKET_EMPTY);
        }
        m.live = 0;
        m.bucket_used = 0;
        for c in &mut m.foreach_cursors {
            *c = 0;
        }
        if !m.iterators.is_empty() {
            let objects = &self.objects;
            let slots = &mut self.slots;
            m.iterators.retain(|&iter_ref| {
                let Some(rec) = objects.get(iter_ref.index as usize) else {
                    return false;
                };
                if rec.generation() != iter_ref.generation || rec.kind() != Kind::MapIterator {
                    return false;
                }
                if slots.get(rec.slots, 0) != owner {
                    return false;
                }
                slots.set(rec.slots, 1, Value::raw(0));
                true
            });
        }
        let new_bytes = m.approx_bytes();
        self.adjust_collection_bytes(old_bytes, new_bytes);
    }

    fn map_compact(&mut self, id: u32) {
        let (old_bytes, new_bucket_cap) = {
            let Some(Some(m)) = self.maps.get_mut(id as usize) else {
                return;
            };
            let old_bytes = m.approx_bytes();
            let owner = Value::object(m.owner);

            // Prune dead or exhausted iterators first.
            if !m.iterators.is_empty() {
                let objects = &self.objects;
                let slots = &self.slots;
                m.iterators.retain(|&iter_ref| {
                    let Some(rec) = objects.get(iter_ref.index as usize) else {
                        return false;
                    };
                    rec.generation() == iter_ref.generation
                        && rec.kind() == Kind::MapIterator
                        && slots.get(rec.slots, 0) == owner
                });
            }

            let cursor_count = m.foreach_cursors.len() + m.iterators.len();
            if cursor_count == 0 {
                let mut w = 0usize;
                for r in 0..m.entries.len() {
                    if !m.entries[r].key.is_hole() {
                        if w != r {
                            m.entries[w] = m.entries[r];
                        }
                        w += 1;
                    }
                }
                m.entries.truncate(w);
            } else {
                let mut cursors: Vec<(u32, CursorTarget)> = Vec::new();
                if cursors.try_reserve_exact(cursor_count).is_err() {
                    // Skip compaction rather than corrupting cursor positions.
                    return;
                }
                for (fi, &pos) in m.foreach_cursors.iter().enumerate() {
                    cursors.push((pos, CursorTarget::ForEach(fi)));
                }
                for &iter_ref in &m.iterators {
                    let rec = self.objects[iter_ref.index as usize];
                    let pos = self.slots.get(rec.slots, 1).as_raw().unwrap_or(0);
                    cursors.push((pos, CursorTarget::Iter(iter_ref)));
                }
                cursors.sort_unstable_by_key(|&(pos, _)| pos);

                let mut ci = 0usize;
                let mut w = 0usize;
                let old_len = m.entries.len();
                for r in 0..old_len {
                    while ci < cursors.len() && cursors[ci].0 <= r as u32 {
                        match cursors[ci].1 {
                            CursorTarget::ForEach(fi) => m.foreach_cursors[fi] = w as u32,
                            CursorTarget::Iter(iter_ref) => {
                                let rec = self.objects[iter_ref.index as usize];
                                self.slots.set(rec.slots, 1, Value::raw(w as u32));
                            }
                        }
                        ci += 1;
                    }
                    if !m.entries[r].key.is_hole() {
                        if w != r {
                            m.entries[w] = m.entries[r];
                        }
                        w += 1;
                    }
                }
                while ci < cursors.len() {
                    match cursors[ci].1 {
                        CursorTarget::ForEach(fi) => m.foreach_cursors[fi] = w as u32,
                        CursorTarget::Iter(iter_ref) => {
                            let rec = self.objects[iter_ref.index as usize];
                            self.slots.set(rec.slots, 1, Value::raw(w as u32));
                        }
                    }
                    ci += 1;
                }
                m.entries.truncate(w);
            }

            if m.entries.is_empty() && m.entries.capacity() > 64 {
                m.entries = Vec::new();
            } else if m.entries.capacity() > 64 && m.entries.len() * 4 < m.entries.capacity() {
                m.entries.shrink_to(m.entries.len().saturating_mul(2).max(16));
            }
            let target_cap = target_bucket_len(m.live);
            (old_bytes, target_cap)
        };

        let new_bytes = self.maps[id as usize]
            .as_ref()
            .map_or(old_bytes, MapData::approx_bytes);
        self.adjust_collection_bytes(old_bytes, new_bytes);
        let _ = self.map_rehash(id, new_bucket_cap);
    }

    pub(crate) fn map_register_iterator(&mut self, id: u32, iter: ObjRef) {
        let Some(Some(m)) = self.maps.get_mut(id as usize) else {
            return;
        };
        let old_bytes = m.approx_bytes();
        // Opportunistically prune dead/exhausted iterators before growing.
        if m.iterators.len() == m.iterators.capacity() && m.iterators.len() >= 8 {
            let owner = Value::object(m.owner);
            let objects = &self.objects;
            let slots = &self.slots;
            m.iterators.retain(|&iter_ref| {
                let Some(rec) = objects.get(iter_ref.index as usize) else {
                    return false;
                };
                rec.generation() == iter_ref.generation
                    && rec.kind() == Kind::MapIterator
                    && slots.get(rec.slots, 0) == owner
            });
        }
        let need_grow = m.iterators.len() == m.iterators.capacity();
        let grow_bytes = m.iterators.capacity().max(4) * 8;
        if need_grow && !self.may_grow(grow_bytes) {
            return;
        }
        let Some(Some(m)) = self.maps.get_mut(id as usize) else {
            return;
        };
        if need_grow && m.iterators.try_reserve(1).is_err() {
            self.set_poison("out of memory");
            return;
        }
        m.iterators.push(iter);
        let new_bytes = m.approx_bytes();
        self.adjust_collection_bytes(old_bytes, new_bytes);
    }

    pub(crate) fn map_unregister_iterator(&mut self, id: u32, iter: ObjRef) {
        let Some(Some(m)) = self.maps.get_mut(id as usize) else {
            return;
        };
        if let Some(pos) = m.iterators.iter().position(|&r| r == iter) {
            m.iterators.swap_remove(pos);
        }
    }

    /// Scans from `cursor` to the next live entry in `map`.
    /// Returns `(Some((key, value, next_cursor)), holes_skipped)` or `(None, holes_skipped)`.
    pub(crate) fn map_next_entry(
        &self,
        id: u32,
        mut cursor: u32,
    ) -> (Option<(Value, Value, u32)>, u32) {
        let Some(Some(m)) = self.maps.get(id as usize) else {
            return (None, 0);
        };
        let mut skipped = 0u32;
        while (cursor as usize) < m.entries.len() {
            let entry = m.entries[cursor as usize];
            cursor += 1;
            if !entry.key.is_hole() {
                return (Some((entry.key, entry.value, cursor)), skipped);
            }
            skipped = skipped.saturating_add(1);
        }
        (None, skipped)
    }

    pub(crate) fn map_push_foreach(&mut self, id: u32) -> bool {
        let Some(Some(m)) = self.maps.get_mut(id as usize) else {
            return false;
        };
        if m.foreach_cursors.len() == m.foreach_cursors.capacity()
            && m.foreach_cursors.try_reserve(1).is_err()
        {
            self.set_poison("out of memory");
            return false;
        }
        m.foreach_cursors.push(0);
        true
    }

    pub(crate) fn map_pop_foreach(&mut self, id: u32) {
        if let Some(Some(m)) = self.maps.get_mut(id as usize) {
            m.foreach_cursors.pop();
        }
    }

    pub(crate) fn map_step_foreach(&mut self, id: u32) -> (Option<(Value, Value)>, u32) {
        let Some(Some(m)) = self.maps.get_mut(id as usize) else {
            return (None, 0);
        };
        let Some(top) = m.foreach_cursors.last_mut() else {
            return (None, 0);
        };
        let mut cursor = *top as usize;
        let mut skipped = 0u32;
        while cursor < m.entries.len() {
            let entry = m.entries[cursor];
            cursor += 1;
            if !entry.key.is_hole() {
                *top = cursor as u32;
                return (Some((entry.key, entry.value)), skipped);
            }
            skipped = skipped.saturating_add(1);
        }
        *top = cursor as u32;
        (None, skipped)
    }

    // ===== Set =====

    pub(crate) fn alloc_set(&mut self, proto: Value) -> ObjRef {
        let shape = self.shapes.root(proto, 1);
        if !self.may_grow(SET_BASE_BYTES) {
            return ObjRef::new(0, 0);
        }
        let obj = self.alloc_object(Kind::Set, shape, 1);
        if obj.index == 0 {
            return obj;
        }
        let data = SetData::new(obj);
        let id = if let Some(id) = self.sets_free.pop() {
            self.sets[id as usize] = Some(data);
            id
        } else {
            if self.sets.len() >= u32::MAX as usize || self.sets.try_reserve(1).is_err() {
                self.set_poison("out of memory");
                return ObjRef::new(0, 0);
            }
            let id = self.sets.len() as u32;
            self.sets.push(Some(data));
            id
        };
        self.collection_bytes += SET_BASE_BYTES;
        self.charge(SET_BASE_BYTES);
        self.set_slot(obj, 0, Value::raw(id));
        obj
    }

    #[inline]
    pub(crate) fn set_id(&self, obj: ObjRef) -> Option<u32> {
        let i = self.idx(obj);
        if self.objects[i].kind() != Kind::Set {
            return None;
        }
        self.slots.get(self.objects[i].slots, 0).as_raw()
    }

    #[inline]
    pub(crate) fn set_size(&self, id: u32) -> usize {
        self.sets
            .get(id as usize)
            .and_then(|o| o.as_ref())
            .map_or(0, |s| s.live)
    }

    fn set_find(
        s: &SetData,
        strings: &mut StringTable,
        bigints: &[BigRec],
        poison: &Cell<Option<&'static str>>,
        key: Value,
        hash: u64,
    ) -> Option<(usize, usize)> {
        if s.buckets.is_empty() {
            return None;
        }
        let mask = s.buckets.len() - 1;
        let mut slot = (hash as usize) & mask;
        loop {
            let b = s.buckets[slot];
            if b == BUCKET_EMPTY {
                return None;
            }
            if b != BUCKET_DELETED {
                let idx = (b - 1) as usize;
                if keys_equal(strings, bigints, poison, s.entries[idx], key) {
                    return Some((slot, idx));
                }
            }
            slot = (slot + 1) & mask;
        }
    }

    pub(crate) fn set_has(&mut self, id: u32, key: Value) -> bool {
        let key = canonicalize_key(key);
        let hash = hash_key(&mut self.strings, &self.bigints, &self.poison, key);
        let Some(Some(s)) = self.sets.get(id as usize) else {
            return false;
        };
        Self::set_find(s, &mut self.strings, &self.bigints, &self.poison, key, hash).is_some()
    }

    fn set_rehash(&mut self, id: u32, new_cap: usize) -> bool {
        let Some(Some(s)) = self.sets.get(id as usize) else {
            return false;
        };
        let old_bytes = s.approx_bytes();
        let old_cap = s.buckets.capacity();
        if new_cap > old_cap && !self.may_grow((new_cap - old_cap) * 4) {
            return false;
        }
        let mut new_buckets = Vec::new();
        if new_cap > 0 {
            if new_buckets.try_reserve_exact(new_cap).is_err() {
                self.set_poison("out of memory");
                return false;
            }
            new_buckets.resize(new_cap, BUCKET_EMPTY);
        }
        let Some(Some(s)) = self.sets.get_mut(id as usize) else {
            return false;
        };
        if new_cap > 0 {
            let mask = new_cap - 1;
            let mut used = 0usize;
            for (idx, &entry) in s.entries.iter().enumerate() {
                if entry.is_hole() {
                    continue;
                }
                let h = hash_key(&mut self.strings, &self.bigints, &self.poison, entry);
                let mut slot = (h as usize) & mask;
                while new_buckets[slot] != BUCKET_EMPTY {
                    slot = (slot + 1) & mask;
                }
                new_buckets[slot] = (idx + 1) as u32;
                used += 1;
            }
            s.bucket_used = used;
        } else {
            s.bucket_used = 0;
        }
        s.buckets = new_buckets;
        let new_bytes = s.approx_bytes();
        self.adjust_collection_bytes(old_bytes, new_bytes);
        true
    }

    pub(crate) fn set_add(&mut self, id: u32, key: Value) {
        self.shade(key);
        let key = canonicalize_key(key);
        let hash = hash_key(&mut self.strings, &self.bigints, &self.poison, key);

        let mut first_deleted: Option<usize> = None;
        let mut empty_slot: usize = 0;
        let need_rehash = {
            let Some(Some(s)) = self.sets.get(id as usize) else {
                return;
            };
            if !s.buckets.is_empty() {
                let mask = s.buckets.len() - 1;
                let mut slot = (hash as usize) & mask;
                loop {
                    let b = s.buckets[slot];
                    if b == BUCKET_EMPTY {
                        empty_slot = slot;
                        break;
                    }
                    if b == BUCKET_DELETED {
                        if first_deleted.is_none() {
                            first_deleted = Some(slot);
                        }
                    } else {
                        let idx = (b - 1) as usize;
                        if keys_equal(&mut self.strings, &self.bigints, &self.poison, s.entries[idx], key) {
                            return;
                        }
                    }
                    slot = (slot + 1) & mask;
                }
            }
            s.buckets.is_empty() || (s.bucket_used + 1) * 10 >= s.buckets.len() * 7
        };

        let (old_bytes, need_entry_grow, entry_grow_bytes, target_buckets, entries_len) = {
            let Some(Some(s)) = self.sets.get(id as usize) else {
                return;
            };
            let need = s.entries.len() == s.entries.capacity();
            let grow = s.entries.capacity().max(4) * 8;
            let new_cap = target_bucket_len(s.live + 1);
            (s.approx_bytes(), need, grow, new_cap, s.entries.len())
        };
        if entries_len >= (u32::MAX as usize - 1) {
            self.set_poison("out of memory");
            return;
        }
        if need_entry_grow && !self.may_grow(entry_grow_bytes) {
            return;
        }
        if need_rehash {
            if !self.set_rehash(id, target_buckets) {
                return;
            }
            let Some(Some(s)) = self.sets.get_mut(id as usize) else {
                return;
            };
            let old_after_rehash = s.approx_bytes();
            if s.entries.len() == s.entries.capacity() && s.entries.try_reserve(1).is_err() {
                self.set_poison("out of memory");
                return;
            }
            let idx = s.entries.len();
            s.entries.push(key);
            let mask = s.buckets.len() - 1;
            let mut slot = (hash as usize) & mask;
            while s.buckets[slot] != BUCKET_EMPTY {
                slot = (slot + 1) & mask;
            }
            s.buckets[slot] = (idx + 1) as u32;
            s.live += 1;
            s.bucket_used += 1;
            let new_bytes = s.approx_bytes();
            self.adjust_collection_bytes(old_after_rehash, new_bytes);
            return;
        }

        let Some(Some(s)) = self.sets.get_mut(id as usize) else {
            return;
        };
        if s.entries.len() == s.entries.capacity() && s.entries.try_reserve(1).is_err() {
            self.set_poison("out of memory");
            return;
        }
        let idx = s.entries.len();
        s.entries.push(key);
        if let Some(del_slot) = first_deleted {
            s.buckets[del_slot] = (idx + 1) as u32;
        } else {
            s.buckets[empty_slot] = (idx + 1) as u32;
            s.bucket_used += 1;
        }
        s.live += 1;
        let new_bytes = s.approx_bytes();
        self.adjust_collection_bytes(old_bytes, new_bytes);
    }

    pub(crate) fn set_delete(&mut self, id: u32, key: Value) -> bool {
        let key = canonicalize_key(key);
        let hash = hash_key(&mut self.strings, &self.bigints, &self.poison, key);
        let should_compact = {
            let Some(Some(s)) = self.sets.get_mut(id as usize) else {
                return false;
            };
            let Some((slot, idx)) =
                Self::set_find(s, &mut self.strings, &self.bigints, &self.poison, key, hash)
            else {
                return false;
            };
            s.buckets[slot] = BUCKET_DELETED;
            s.entries[idx] = Value::HOLE;
            s.live -= 1;
            s.entries.len() >= 16 && s.live * 4 < s.entries.len()
        };
        if should_compact {
            self.set_compact(id);
        }
        true
    }

    pub(crate) fn set_clear(&mut self, id: u32) {
        let Some(Some(s)) = self.sets.get_mut(id as usize) else {
            return;
        };
        let old_bytes = s.approx_bytes();
        let owner = Value::object(s.owner);
        if s.entries.capacity() > 64 {
            s.entries = Vec::new();
        } else {
            s.entries.clear();
        }
        if s.buckets.capacity() > 128 {
            s.buckets = Vec::new();
        } else {
            s.buckets.fill(BUCKET_EMPTY);
        }
        s.live = 0;
        s.bucket_used = 0;
        for c in &mut s.foreach_cursors {
            *c = 0;
        }
        if !s.iterators.is_empty() {
            let objects = &self.objects;
            let slots = &mut self.slots;
            s.iterators.retain(|&iter_ref| {
                let Some(rec) = objects.get(iter_ref.index as usize) else {
                    return false;
                };
                if rec.generation() != iter_ref.generation || rec.kind() != Kind::SetIterator {
                    return false;
                }
                if slots.get(rec.slots, 0) != owner {
                    return false;
                }
                slots.set(rec.slots, 1, Value::raw(0));
                true
            });
        }
        let new_bytes = s.approx_bytes();
        self.adjust_collection_bytes(old_bytes, new_bytes);
    }

    fn set_compact(&mut self, id: u32) {
        let (old_bytes, new_bucket_cap) = {
            let Some(Some(s)) = self.sets.get_mut(id as usize) else {
                return;
            };
            let old_bytes = s.approx_bytes();
            let owner = Value::object(s.owner);

            if !s.iterators.is_empty() {
                let objects = &self.objects;
                let slots = &self.slots;
                s.iterators.retain(|&iter_ref| {
                    let Some(rec) = objects.get(iter_ref.index as usize) else {
                        return false;
                    };
                    rec.generation() == iter_ref.generation
                        && rec.kind() == Kind::SetIterator
                        && slots.get(rec.slots, 0) == owner
                });
            }

            let cursor_count = s.foreach_cursors.len() + s.iterators.len();
            if cursor_count == 0 {
                let mut w = 0usize;
                for r in 0..s.entries.len() {
                    if !s.entries[r].is_hole() {
                        if w != r {
                            s.entries[w] = s.entries[r];
                        }
                        w += 1;
                    }
                }
                s.entries.truncate(w);
            } else {
                let mut cursors: Vec<(u32, CursorTarget)> = Vec::new();
                if cursors.try_reserve_exact(cursor_count).is_err() {
                    return;
                }
                for (fi, &pos) in s.foreach_cursors.iter().enumerate() {
                    cursors.push((pos, CursorTarget::ForEach(fi)));
                }
                for &iter_ref in &s.iterators {
                    let rec = self.objects[iter_ref.index as usize];
                    let pos = self.slots.get(rec.slots, 1).as_raw().unwrap_or(0);
                    cursors.push((pos, CursorTarget::Iter(iter_ref)));
                }
                cursors.sort_unstable_by_key(|&(pos, _)| pos);

                let mut ci = 0usize;
                let mut w = 0usize;
                let old_len = s.entries.len();
                for r in 0..old_len {
                    while ci < cursors.len() && cursors[ci].0 <= r as u32 {
                        match cursors[ci].1 {
                            CursorTarget::ForEach(fi) => s.foreach_cursors[fi] = w as u32,
                            CursorTarget::Iter(iter_ref) => {
                                let rec = self.objects[iter_ref.index as usize];
                                self.slots.set(rec.slots, 1, Value::raw(w as u32));
                            }
                        }
                        ci += 1;
                    }
                    if !s.entries[r].is_hole() {
                        if w != r {
                            s.entries[w] = s.entries[r];
                        }
                        w += 1;
                    }
                }
                while ci < cursors.len() {
                    match cursors[ci].1 {
                        CursorTarget::ForEach(fi) => s.foreach_cursors[fi] = w as u32,
                        CursorTarget::Iter(iter_ref) => {
                            let rec = self.objects[iter_ref.index as usize];
                            self.slots.set(rec.slots, 1, Value::raw(w as u32));
                        }
                    }
                    ci += 1;
                }
                s.entries.truncate(w);
            }

            if s.entries.is_empty() && s.entries.capacity() > 64 {
                s.entries = Vec::new();
            } else if s.entries.capacity() > 64 && s.entries.len() * 4 < s.entries.capacity() {
                s.entries.shrink_to(s.entries.len().saturating_mul(2).max(16));
            }
            let target_cap = target_bucket_len(s.live);
            (old_bytes, target_cap)
        };

        let new_bytes = self.sets[id as usize]
            .as_ref()
            .map_or(old_bytes, SetData::approx_bytes);
        self.adjust_collection_bytes(old_bytes, new_bytes);
        let _ = self.set_rehash(id, new_bucket_cap);
    }

    pub(crate) fn set_register_iterator(&mut self, id: u32, iter: ObjRef) {
        let Some(Some(s)) = self.sets.get_mut(id as usize) else {
            return;
        };
        let old_bytes = s.approx_bytes();
        if s.iterators.len() == s.iterators.capacity() && s.iterators.len() >= 8 {
            let owner = Value::object(s.owner);
            let objects = &self.objects;
            let slots = &self.slots;
            s.iterators.retain(|&iter_ref| {
                let Some(rec) = objects.get(iter_ref.index as usize) else {
                    return false;
                };
                rec.generation() == iter_ref.generation
                    && rec.kind() == Kind::SetIterator
                    && slots.get(rec.slots, 0) == owner
            });
        }
        let need_grow = s.iterators.len() == s.iterators.capacity();
        let grow_bytes = s.iterators.capacity().max(4) * 8;
        if need_grow && !self.may_grow(grow_bytes) {
            return;
        }
        let Some(Some(s)) = self.sets.get_mut(id as usize) else {
            return;
        };
        if need_grow && s.iterators.try_reserve(1).is_err() {
            self.set_poison("out of memory");
            return;
        }
        s.iterators.push(iter);
        let new_bytes = s.approx_bytes();
        self.adjust_collection_bytes(old_bytes, new_bytes);
    }

    pub(crate) fn set_unregister_iterator(&mut self, id: u32, iter: ObjRef) {
        let Some(Some(s)) = self.sets.get_mut(id as usize) else {
            return;
        };
        if let Some(pos) = s.iterators.iter().position(|&r| r == iter) {
            s.iterators.swap_remove(pos);
        }
    }

    pub(crate) fn set_next_entry(&self, id: u32, mut cursor: u32) -> (Option<(Value, u32)>, u32) {
        let Some(Some(s)) = self.sets.get(id as usize) else {
            return (None, 0);
        };
        let mut skipped = 0u32;
        while (cursor as usize) < s.entries.len() {
            let value = s.entries[cursor as usize];
            cursor += 1;
            if !value.is_hole() {
                return (Some((value, cursor)), skipped);
            }
            skipped = skipped.saturating_add(1);
        }
        (None, skipped)
    }

    pub(crate) fn set_push_foreach(&mut self, id: u32) -> bool {
        let Some(Some(s)) = self.sets.get_mut(id as usize) else {
            return false;
        };
        if s.foreach_cursors.len() == s.foreach_cursors.capacity()
            && s.foreach_cursors.try_reserve(1).is_err()
        {
            self.set_poison("out of memory");
            return false;
        }
        s.foreach_cursors.push(0);
        true
    }

    pub(crate) fn set_pop_foreach(&mut self, id: u32) {
        if let Some(Some(s)) = self.sets.get_mut(id as usize) {
            s.foreach_cursors.pop();
        }
    }

    pub(crate) fn set_step_foreach(&mut self, id: u32) -> (Option<Value>, u32) {
        let Some(Some(s)) = self.sets.get_mut(id as usize) else {
            return (None, 0);
        };
        let Some(top) = s.foreach_cursors.last_mut() else {
            return (None, 0);
        };
        let mut cursor = *top as usize;
        let mut skipped = 0u32;
        while cursor < s.entries.len() {
            let value = s.entries[cursor];
            cursor += 1;
            if !value.is_hole() {
                *top = cursor as u32;
                return (Some(value), skipped);
            }
            skipped = skipped.saturating_add(1);
        }
        *top = cursor as u32;
        (None, skipped)
    }

    /// Snapshots all current live entries of `src_id` into `dst_id` (a fresh empty set).
    pub(crate) fn set_copy_into(&mut self, src_id: u32, dst_id: u32) {
        let len = self
            .sets
            .get(src_id as usize)
            .and_then(|o| o.as_ref())
            .map_or(0, |s| s.entries.len());
        for i in 0..len {
            let value = match self
                .sets
                .get(src_id as usize)
                .and_then(|o| o.as_ref())
                .and_then(|s| s.entries.get(i))
            {
                Some(&v) if !v.is_hole() => v,
                _ => continue,
            };
            self.set_add(dst_id, value);
            if self.poison().is_some() {
                return;
            }
        }
    }

    // ===== WeakMap =====

    pub(crate) fn alloc_weak_map(&mut self, proto: Value) -> ObjRef {
        let shape = self.shapes.root(proto, 1);
        if !self.may_grow(WEAK_MAP_BASE_BYTES) {
            return ObjRef::new(0, 0);
        }
        let obj = self.alloc_object(Kind::WeakMap, shape, 1);
        if obj.index == 0 {
            return obj;
        }
        let data = WeakMapData::new();
        let id = if let Some(id) = self.weak_maps_free.pop() {
            self.weak_maps[id as usize] = Some(data);
            id
        } else {
            if self.weak_maps.len() >= u32::MAX as usize || self.weak_maps.try_reserve(1).is_err() {
                self.set_poison("out of memory");
                return ObjRef::new(0, 0);
            }
            let id = self.weak_maps.len() as u32;
            self.weak_maps.push(Some(data));
            id
        };
        self.collection_bytes += WEAK_MAP_BASE_BYTES;
        self.charge(WEAK_MAP_BASE_BYTES);
        self.set_slot(obj, 0, Value::raw(id));
        obj
    }

    #[inline]
    pub(crate) fn weak_map_id(&self, obj: ObjRef) -> Option<u32> {
        let i = self.idx(obj);
        if self.objects[i].kind() != Kind::WeakMap {
            return None;
        }
        self.slots.get(self.objects[i].slots, 0).as_raw()
    }

    #[inline]
    pub(crate) fn weak_map_get(&self, id: u32, key: Value) -> Option<Value> {
        self.weak_maps
            .get(id as usize)
            .and_then(|o| o.as_ref())
            .and_then(|wm| wm.entries.get(&key.bits()).copied())
    }

    #[inline]
    pub(crate) fn weak_map_has(&self, id: u32, key: Value) -> bool {
        self.weak_maps
            .get(id as usize)
            .and_then(|o| o.as_ref())
            .is_some_and(|wm| wm.entries.contains_key(&key.bits()))
    }

    pub(crate) fn weak_map_set(&mut self, id: u32, key: Value, value: Value) {
        let (old_bytes, need_grow, grow_bytes) = {
            let Some(Some(wm)) = self.weak_maps.get(id as usize) else {
                return;
            };
            let already = wm.entries.contains_key(&key.bits());
            let need = !already && wm.entries.len() == wm.entries.capacity();
            let grow = wm.entries.capacity().max(4) * 24;
            (wm.approx_bytes(), need, grow)
        };
        if need_grow && !self.may_grow(grow_bytes) {
            return;
        }
        let Some(Some(wm)) = self.weak_maps.get_mut(id as usize) else {
            return;
        };
        if need_grow && wm.entries.try_reserve(1).is_err() {
            self.set_poison("out of memory");
            return;
        }
        wm.entries.insert(key.bits(), value);
        let new_bytes = wm.approx_bytes();
        self.adjust_collection_bytes(old_bytes, new_bytes);
    }

    pub(crate) fn weak_map_delete(&mut self, id: u32, key: Value) -> bool {
        let Some(Some(wm)) = self.weak_maps.get_mut(id as usize) else {
            return false;
        };
        wm.entries.remove(&key.bits()).is_some()
    }

    // ===== WeakSet =====

    pub(crate) fn alloc_weak_set(&mut self, proto: Value) -> ObjRef {
        let shape = self.shapes.root(proto, 1);
        if !self.may_grow(WEAK_SET_BASE_BYTES) {
            return ObjRef::new(0, 0);
        }
        let obj = self.alloc_object(Kind::WeakSet, shape, 1);
        if obj.index == 0 {
            return obj;
        }
        let data = WeakSetData::new();
        let id = if let Some(id) = self.weak_sets_free.pop() {
            self.weak_sets[id as usize] = Some(data);
            id
        } else {
            if self.weak_sets.len() >= u32::MAX as usize || self.weak_sets.try_reserve(1).is_err() {
                self.set_poison("out of memory");
                return ObjRef::new(0, 0);
            }
            let id = self.weak_sets.len() as u32;
            self.weak_sets.push(Some(data));
            id
        };
        self.collection_bytes += WEAK_SET_BASE_BYTES;
        self.charge(WEAK_SET_BASE_BYTES);
        self.set_slot(obj, 0, Value::raw(id));
        obj
    }

    #[inline]
    pub(crate) fn weak_set_id(&self, obj: ObjRef) -> Option<u32> {
        let i = self.idx(obj);
        if self.objects[i].kind() != Kind::WeakSet {
            return None;
        }
        self.slots.get(self.objects[i].slots, 0).as_raw()
    }

    #[inline]
    pub(crate) fn weak_set_has(&self, id: u32, key: Value) -> bool {
        self.weak_sets
            .get(id as usize)
            .and_then(|o| o.as_ref())
            .is_some_and(|ws| ws.entries.contains(&key.bits()))
    }

    pub(crate) fn weak_set_add(&mut self, id: u32, key: Value) {
        let (old_bytes, need_grow, grow_bytes) = {
            let Some(Some(ws)) = self.weak_sets.get(id as usize) else {
                return;
            };
            let already = ws.entries.contains(&key.bits());
            let need = !already && ws.entries.len() == ws.entries.capacity();
            let grow = ws.entries.capacity().max(4) * 16;
            (ws.approx_bytes(), need, grow)
        };
        if need_grow && !self.may_grow(grow_bytes) {
            return;
        }
        let Some(Some(ws)) = self.weak_sets.get_mut(id as usize) else {
            return;
        };
        if need_grow && ws.entries.try_reserve(1).is_err() {
            self.set_poison("out of memory");
            return;
        }
        ws.entries.insert(key.bits());
        let new_bytes = ws.approx_bytes();
        self.adjust_collection_bytes(old_bytes, new_bytes);
    }

    pub(crate) fn weak_set_delete(&mut self, id: u32, key: Value) -> bool {
        let Some(Some(ws)) = self.weak_sets.get_mut(id as usize) else {
            return false;
        };
        ws.entries.remove(&key.bits())
    }

    // ===== GC hooks =====

    /// Frees side-table storage owned by a collection object during sweep.
    pub(crate) fn free_collection_object(&mut self, kind: Kind, slots_offset: u32) {
        let Some(id) = self.slots.get(slots_offset, 0).as_raw() else {
            return;
        };
        match kind {
            Kind::Map => {
                if let Some(slot) = self.maps.get_mut(id as usize)
                    && let Some(m) = slot.take()
                {
                    self.collection_bytes = self.collection_bytes.saturating_sub(m.approx_bytes());
                    self.maps_free.push(id);
                }
            }
            Kind::Set => {
                if let Some(slot) = self.sets.get_mut(id as usize)
                    && let Some(s) = slot.take()
                {
                    self.collection_bytes = self.collection_bytes.saturating_sub(s.approx_bytes());
                    self.sets_free.push(id);
                }
            }
            Kind::WeakMap => {
                if let Some(slot) = self.weak_maps.get_mut(id as usize)
                    && let Some(wm) = slot.take()
                {
                    self.collection_bytes = self.collection_bytes.saturating_sub(wm.approx_bytes());
                    self.weak_maps_free.push(id);
                }
            }
            Kind::WeakSet => {
                if let Some(slot) = self.weak_sets.get_mut(id as usize)
                    && let Some(ws) = slot.take()
                {
                    self.collection_bytes = self.collection_bytes.saturating_sub(ws.approx_bytes());
                    self.weak_sets_free.push(id);
                }
            }
            _ => {}
        }
    }
}

/// Cleans up dead weak entries in live `WeakMap`/`WeakSet` tables and dead
/// iterator back-references in live `Map`/`Set` tables, returning the updated
/// total `collection_bytes`. Called during `Heap::sweep` after unmarked
/// objects have been freed.
pub(crate) fn sweep_tables(
    maps: &mut [Option<MapData>],
    sets: &mut [Option<SetData>],
    weak_maps: &mut [Option<WeakMapData>],
    weak_sets: &mut [Option<WeakSetData>],
    obj_marks: &[u64],
    sym_marks: &[u64],
) -> usize {
    #[inline]
    fn test_bit(bits: &[u64], index: usize) -> bool {
        bits.get(index / 64)
            .is_some_and(|word| word & (1u64 << (index % 64)) != 0)
    }

    let first_ordinary_sym = WELL_KNOWN_SYMBOLS.len() + 1;
    let is_key_alive = |bits: u64| -> bool {
        let key = Value::from_bits(bits);
        if let Some(o) = key.as_object() {
            return test_bit(obj_marks, o.index as usize);
        }
        if let Some(s) = key.as_symbol() {
            let idx = s.index as usize;
            return (idx > 0 && idx < first_ordinary_sym) || test_bit(sym_marks, idx);
        }
        false
    };

    let mut total_bytes = 0usize;

    for m in maps.iter_mut().flatten() {
        if !m.iterators.is_empty() {
            m.iterators.retain(|r| test_bit(obj_marks, r.index as usize));
        }
        total_bytes += m.approx_bytes();
    }
    for s in sets.iter_mut().flatten() {
        if !s.iterators.is_empty() {
            s.iterators.retain(|r| test_bit(obj_marks, r.index as usize));
        }
        total_bytes += s.approx_bytes();
    }
    for wm in weak_maps.iter_mut().flatten() {
        wm.entries.retain(|&k, _| is_key_alive(k));
        if wm.entries.capacity() > 64 && wm.entries.len() * 4 < wm.entries.capacity() {
            wm.entries.shrink_to_fit();
        }
        total_bytes += wm.approx_bytes();
    }
    for ws in weak_sets.iter_mut().flatten() {
        ws.entries.retain(|&k| is_key_alive(k));
        if ws.entries.capacity() > 64 && ws.entries.len() * 4 < ws.entries.capacity() {
            ws.entries.shrink_to_fit();
        }
        total_bytes += ws.approx_bytes();
    }

    total_bytes
}
