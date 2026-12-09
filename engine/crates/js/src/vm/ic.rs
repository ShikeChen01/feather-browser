//! Inline caches: what a property instruction found last, per site.
//!
//! Every `GetField` and `SetField` instruction has a site (its extension
//! word, `FunctionCode::sites`). A function whose sites have missed a few
//! times gets a table beside its code, per agent: two entries a site (the
//! last two shapes seen there, most recent first), four words each:
//!
//! * the receiver's shape;
//! * its kind (top 6 bits) and the slot;
//! * where the property is: 0 for the receiver itself, the index of the
//!   receiver's prototype for one found there, or [`TRANSITION`] for an
//!   assignment that adds the property;
//! * the prototype's shape, or the receiver's shape after the addition.
//!
//! A transition shape never changes while it lives, so a receiver of the
//! shape in the entry has the property in that slot (or, for a prototype
//! entry, lacks it and has that prototype). What a shape id cannot show is
//! counted by `ShapeTable::ic_epoch`, kept in the table's first word: an
//! entry is used only while the two are equal. Entries hold no values, so
//! the collector never looks at them.
//!
//! No proxy, typed array, `length` of an array, object whose properties
//! are made on first use (`F_LAZY`), accessor or internal value is ever
//! cached: the slow path handles those.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use crate::heap::shape::{ATTR_ACCESSOR, ATTR_WRITABLE};
use crate::heap::{F_NONEXT, Heap, Key, Kind, ObjRec};
use crate::value::{ObjRef, Value};

/// Entries per site.
const WAYS: usize = 2;
/// Words per entry.
const WORDS: usize = 4;
const SITE_WORDS: usize = WAYS * WORDS;
/// Misses of a function's sites before it gets a table: code that runs
/// once (most of a page's) never pays for one.
const WARM: u32 = 8;
/// Where-word of an entry that adds the property.
const TRANSITION: u32 = u32::MAX;
const SLOT_BITS: u32 = 26;
const SLOT_MASK: u32 = (1 << SLOT_BITS) - 1;
/// Prototypes looked through when an assignment is checked for setters.
const CHAIN_LIMIT: usize = 64;

/// The caches of one function.
#[derive(Default)]
pub(crate) struct FnIc {
    misses: AtomicU32,
    table: OnceLock<Box<[AtomicU32]>>,
}

impl FnIc {
    /// The table, if the function has one.
    #[inline]
    pub(crate) fn table(&self) -> &[AtomicU32] {
        self.table.get().map_or(&[], |t| &t[..])
    }

    /// Counts a miss; the table once the function is warm (made now if
    /// need be), else nothing.
    pub(crate) fn warm(&self, sites: usize) -> Option<&[AtomicU32]> {
        if let Some(table) = self.table.get() {
            return Some(table);
        }
        let misses = self.misses.load(Relaxed) + 1;
        self.misses.store(misses, Relaxed);
        if misses < WARM || sites == 0 {
            return None;
        }
        let table = self
            .table
            .get_or_init(|| (0..1 + sites * SITE_WORDS).map(|_| AtomicU32::new(0)).collect());
        Some(table)
    }

    fn bytes(&self) -> usize {
        self.table.get().map_or(0, |t| t.len() * 4)
    }
}

/// The caches of one linked script: a slot per function, made when the
/// first of them is.
pub(crate) struct IcStore {
    functions: usize,
    fns: OnceLock<Box<[FnIc]>>,
}

impl IcStore {
    pub(crate) fn new(functions: usize) -> IcStore {
        IcStore {
            functions,
            fns: OnceLock::new(),
        }
    }

    /// The caches of function `func`, if the store has its slots yet.
    #[inline]
    pub(crate) fn function(&self, func: u32) -> Option<&FnIc> {
        self.fns.get()?.get(func as usize)
    }

    /// The caches of function `func`, making the store's slots if need be.
    pub(crate) fn function_or_make(&self, func: u32) -> Option<&FnIc> {
        self.fns
            .get_or_init(|| (0..self.functions).map(|_| FnIc::default()).collect())
            .get(func as usize)
    }

    /// Bytes of the tables made so far.
    pub(crate) fn bytes(&self) -> usize {
        self.fns.get().map_or(0, |fns| {
            fns.len() * std::mem::size_of::<FnIc>() + fns.iter().map(FnIc::bytes).sum::<usize>()
        })
    }
}

#[inline(always)]
fn site_words(table: &[AtomicU32], site: usize, epoch: u32) -> Option<&[AtomicU32]> {
    let start = 1 + site * SITE_WORDS;
    let words = table.get(start..start + SITE_WORDS)?;
    (table[0].load(Relaxed) == epoch).then_some(words)
}

/// `base.key` from the cache of `site`, if it holds.
#[inline(always)]
pub(crate) fn get(heap: &Heap, table: &[AtomicU32], site: usize, base: Value) -> Option<Value> {
    let o = base.as_object()?;
    let words = site_words(table, site, heap.shapes.ic_epoch)?;
    let rec = &heap.objects[heap.idx(o)];
    for entry in words.chunks_exact(WORDS) {
        if entry[0].load(Relaxed) != rec.shape {
            continue;
        }
        let ks = entry[1].load(Relaxed);
        if ks >> SLOT_BITS != rec.ic_kind() {
            continue;
        }
        let at = entry[2].load(Relaxed);
        let slots = if at == 0 {
            rec.slots
        } else if at == TRANSITION {
            continue;
        } else {
            let holder = &heap.objects[at as usize];
            if holder.shape != entry[3].load(Relaxed) {
                continue;
            }
            holder.slots
        };
        let value = heap.slots.get(slots, (ks & SLOT_MASK) as usize);
        return (!value.is_internal()).then_some(value);
    }
    None
}

/// `base.key = value` by the cache of `site`; false if it does not hold
/// (nothing was done).
#[inline(always)]
pub(crate) fn set(
    heap: &mut Heap,
    table: &[AtomicU32],
    site: usize,
    base: Value,
    value: Value,
) -> bool {
    let Some(o) = base.as_object() else {
        return false;
    };
    let Some(words) = site_words(table, site, heap.shapes.ic_epoch) else {
        return false;
    };
    let i = heap.idx(o);
    let rec = heap.objects[i];
    for entry in words.chunks_exact(WORDS) {
        if entry[0].load(Relaxed) != rec.shape {
            continue;
        }
        let ks = entry[1].load(Relaxed);
        if ks >> SLOT_BITS != rec.ic_kind() {
            continue;
        }
        let slot = (ks & SLOT_MASK) as usize;
        match entry[2].load(Relaxed) {
            0 => {
                if heap.slots.get(rec.slots, slot).is_internal() {
                    return false;
                }
                heap.slots.set(rec.slots, slot, value);
                return true;
            }
            TRANSITION => {
                if rec.has(F_NONEXT) {
                    return false;
                }
                let to = entry[3].load(Relaxed);
                heap.objects[i].shape = to;
                heap.shade_shape(to);
                heap.set_slot_at(i, slot, value);
                return true;
            }
            _ => continue,
        }
    }
    false
}

/// Whether `rec` may be looked at by a cache entry for `key`.
#[inline]
fn cacheable(rec: &ObjRec, is_length: bool) -> bool {
    rec.ic_kind() < 1 << (32 - SLOT_BITS)
        && !matches!(
            rec.kind(),
            Kind::Proxy | Kind::TypedArray | Kind::Env | Kind::WithEnv | Kind::Namespace
        )
        && !(is_length && rec.kind() == Kind::Array)
}

/// Puts `entry` first in the entries of `site`, the older one second.
fn insert(table: &[AtomicU32], site: usize, epoch: u32, entry: [u32; WORDS]) {
    let start = 1 + site * SITE_WORDS;
    let Some(words) = table.get(start..start + SITE_WORDS) else {
        return;
    };
    if table[0].load(Relaxed) != epoch {
        for word in &table[1..] {
            word.store(0, Relaxed);
        }
        table[0].store(epoch, Relaxed);
    }
    let same = words[0].load(Relaxed) == entry[0] && words[1].load(Relaxed) == entry[1];
    if !same {
        for w in 0..WORDS {
            words[WORDS + w].store(words[w].load(Relaxed), Relaxed);
        }
    }
    for (word, value) in words.iter().zip(entry) {
        word.store(value, Relaxed);
    }
}

/// After a `base.key` the slow path did: caches where the property is,
/// when it is a data property of the receiver or of its prototype.
pub(crate) fn fill_get(heap: &Heap, table: &[AtomicU32], site: usize, o: ObjRef, key: Key, is_length: bool) {
    let i = heap.idx(o);
    let rec = heap.objects[i];
    if i == 0 || !cacheable(&rec, is_length) {
        return;
    }
    let kind = rec.ic_kind() << SLOT_BITS;
    let epoch = heap.shapes.ic_epoch;
    match heap.lookup(i, key) {
        Some((slot, attrs)) => {
            if attrs & ATTR_ACCESSOR == 0 && slot <= SLOT_MASK {
                insert(table, site, epoch, [rec.shape, kind | slot, 0, 0]);
            }
        }
        None => {
            // A dictionary gains properties in place: whether it has the
            // key is not in its shape id.
            if heap.shapes.is_dict(rec.shape) {
                return;
            }
            let Some(proto) = heap.prototype(i).as_object() else {
                return;
            };
            let h = heap.idx(proto);
            let holder = heap.objects[h];
            if h == 0 || !cacheable(&holder, is_length) {
                return;
            }
            if let Some((slot, attrs)) = heap.lookup(h, key)
                && attrs & ATTR_ACCESSOR == 0
                && slot <= SLOT_MASK
            {
                insert(table, site, epoch, [rec.shape, kind | slot, h as u32, holder.shape]);
            }
        }
    }
}

/// After a `base.key = value` the slow path did: `before` was the
/// receiver's shape. Caches the assignment to an own data property, or
/// the addition of one when nothing on the prototype chain has a say in
/// it (no setter, no read-only property, no proxy).
pub(crate) fn fill_set(
    heap: &Heap,
    table: &[AtomicU32],
    site: usize,
    o: ObjRef,
    key: Key,
    is_length: bool,
    before: (u32, u32),
) {
    let i = heap.idx(o);
    let rec = heap.objects[i];
    if i == 0 || !cacheable(&rec, is_length) || rec.ic_kind() != before.1 {
        return;
    }
    let kind = rec.ic_kind() << SLOT_BITS;
    let epoch = heap.shapes.ic_epoch;
    let Some((slot, attrs)) = heap.lookup(i, key) else {
        return;
    };
    if attrs & (ATTR_ACCESSOR | ATTR_WRITABLE) != ATTR_WRITABLE || slot > SLOT_MASK {
        return;
    }
    if rec.shape == before.0 {
        insert(table, site, epoch, [rec.shape, kind | slot, 0, 0]);
        return;
    }
    // Added: the receiver went from `before` to its child for `key`.
    let (from, to) = (before.0, rec.shape);
    if heap.shapes.is_dict(from)
        || heap.shapes.is_dict(to)
        || !heap.shapes.is_child(from, to, key)
    {
        return;
    }
    let mut proto = heap.shapes.proto(from);
    for _ in 0..CHAIN_LIMIT {
        let Some(p) = proto.as_object() else {
            insert(table, site, epoch, [from, kind | slot, TRANSITION, to]);
            return;
        };
        let pi = heap.idx(p);
        let prec = heap.objects[pi];
        if pi == 0 || !cacheable(&prec, is_length) {
            return;
        }
        if let Some((_, attrs)) = heap.lookup(pi, key)
            && attrs & (ATTR_ACCESSOR | ATTR_WRITABLE) != ATTR_WRITABLE
        {
            return;
        }
        proto = heap.prototype(pi);
    }
}
