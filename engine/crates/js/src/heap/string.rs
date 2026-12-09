//! Strings: sequences of UTF-16 code units (lone surrogates are legal),
//! stored flat in one of two widths, with concatenation ropes and an intern
//! table for property keys.
//!
//! * A string whose units are all below 256 is stored one byte per unit;
//!   any other string two bytes per unit. The choice is canonical, so equal
//!   strings have equal representations.
//! * `a + b` on long operands makes a rope record; the first operation that
//!   needs the units flattens it in place, without recursion.
//! * An interned string is the unique record for its content. Its index is
//!   the property key ([`super::Key`]). A string that has been used as a key
//!   remembers the interned record, so the second use does not hash.

use super::objtable::{Record, Table};

/// Records per page of the string table (5 KiB of records).
const STRING_PAGE: usize = 128;
const PAGE_BITS: u32 = STRING_PAGE.trailing_zeros();
use crate::value::StrRef;
use std::cell::Cell;
use std::cmp::Ordering;

pub(crate) enum StrData {
    Free,
    Latin1(Box<[u8]>),
    Wide(Box<[u16]>),
    /// Concatenation of two records.
    Rope(u32, u32),
}

pub(crate) struct StrRec {
    pub(crate) data: StrData,
    /// Length in code units; for a free record, nothing.
    pub(crate) len: u32,
    /// Cached hash; 0 when not computed.
    hash: u32,
    /// The interned record with the same content (itself if interned);
    /// 0 when not known.
    pub(crate) atom: u32,
    pub(crate) generation: u16,
    pub(crate) interned: bool,
    /// Never collected: the empty string, the one-unit strings, the names
    /// the engine itself uses.
    pub(crate) permanent: bool,
    /// A rope with a two-byte leaf somewhere.
    wide: bool,
}

/// The units of a flat string.
#[derive(Clone, Copy)]
pub(crate) enum StrView<'a> {
    Latin1(&'a [u8]),
    Wide(&'a [u16]),
}

impl StrView<'_> {
    #[inline]
    pub(crate) fn len(&self) -> usize {
        match self {
            StrView::Latin1(b) => b.len(),
            StrView::Wide(w) => w.len(),
        }
    }

    #[inline]
    pub(crate) fn at(&self, index: usize) -> Option<u16> {
        match self {
            StrView::Latin1(b) => b.get(index).map(|&u| u16::from(u)),
            StrView::Wide(w) => w.get(index).copied(),
        }
    }

    pub(crate) fn to_vec(self) -> Vec<u16> {
        match self {
            StrView::Latin1(b) => b.iter().map(|&u| u16::from(u)).collect(),
            StrView::Wide(w) => w.to_vec(),
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = u16> + '_ {
        (0..self.len()).filter_map(|i| self.at(i))
    }
}

/// Results shorter than this are copied; longer ones become ropes.
const ROPE_MIN: u32 = 32;

impl super::objtable::Record for StrRec {
    fn free_record(generation: u16) -> StrRec {
        StrRec {
            data: StrData::Free,
            len: 0,
            hash: 0,
            atom: 0,
            generation,
            interned: false,
            permanent: false,
            wide: false,
        }
    }

    #[inline]
    fn generation(&self) -> u16 {
        self.generation
    }

    #[inline]
    fn is_free(&self) -> bool {
        matches!(self.data, StrData::Free) && !self.permanent
    }
}

pub(crate) struct StringTable {
    /// The records, in pages that are given back when all their records
    /// are free (`objtable`).
    recs: Table<StrRec, STRING_PAGE>,
    free: Vec<u32>,
    /// Open-addressing table of interned record indices (0: empty slot).
    intern: Vec<u32>,
    interned: usize,
    /// Bytes of string data held.
    data_bytes: usize,
    /// The interned one-unit strings below 256, made on demand.
    single: Box<[u32; 256]>,
    /// Live records per page, counted by the sweep for `trim`.
    page_live: Vec<u32>,
    pub(crate) empty: u32,
    /// Generation of records pushed anew: bumped whenever free records are
    /// cut off the end, so that a stale reference to a cut record does not
    /// match the record that later takes its index.
    fresh_generation: u16,
}

#[inline]
fn hash_latin1(bytes: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for &b in bytes {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    // 0 means "not computed".
    h | 1
}

#[inline]
fn hash_wide(units: &[u16]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for &u in units {
        h ^= u32::from(u);
        h = h.wrapping_mul(0x0100_0193);
    }
    h | 1
}

/// Splits text into the canonical storage: bytes if every character is
/// below U+0100, UTF-16 units otherwise.
fn storage_of_str(text: &str) -> StrData {
    if text.is_ascii() {
        return StrData::Latin1(text.as_bytes().into());
    }
    if text.chars().all(|c| (c as u32) < 256) {
        StrData::Latin1(text.chars().map(|c| c as u8).collect())
    } else {
        StrData::Wide(text.encode_utf16().collect())
    }
}

fn storage_of_units(units: &[u16]) -> StrData {
    if units.iter().all(|&u| u < 256) {
        StrData::Latin1(units.iter().map(|&u| u as u8).collect())
    } else {
        StrData::Wide(units.into())
    }
}

fn data_size(data: &StrData) -> usize {
    match data {
        StrData::Latin1(b) => b.len(),
        StrData::Wide(w) => w.len() * 2,
        _ => 0,
    }
}

impl StringTable {
    pub(crate) fn new() -> StringTable {
        let mut table = StringTable {
            recs: Table::new(),
            free: Vec::new(),
            intern: vec![0; 256],
            interned: 0,
            data_bytes: 0,
            single: Box::new([0; 256]),
            page_live: Vec::new(),
            empty: 0,
            fresh_generation: 0,
        };
        // Record 0 is never a string: 0 marks empty slots and unknown atoms.
        let _ = table.recs.push(StrRec {
            permanent: true,
            ..StrRec::free_record(0)
        });
        table.empty = table.intern_str("");
        table.recs[table.empty as usize].permanent = true;
        table
    }

    /// The index space: every record has an index below this.
    pub(crate) fn len(&self) -> usize {
        self.recs.len()
    }

    /// Records held in memory, and the directory's bytes in records.
    pub(crate) fn resident_records(&self) -> usize {
        self.recs.resident_records() + self.recs.directory_bytes() / 40
    }

    pub(crate) fn bytes(&self) -> usize {
        self.data_bytes
    }

    /// Index of the record `s` names; 0 leads to the empty string. A stale
    /// reference poisons the heap.
    #[inline]
    pub(crate) fn check(&self, s: StrRef, poison: &Cell<Option<&'static str>>) -> u32 {
        match self.recs.get(s.index as usize) {
            Some(rec) if rec.generation == s.generation && !matches!(rec.data, StrData::Free) => {
                s.index
            }
            _ => {
                if poison.get().is_none() {
                    poison.set(Some("internal error: stale string reference"));
                }
                self.empty
            }
        }
    }

    /// The reference to the live record at `index`.
    #[inline]
    pub(crate) fn atom_ref(&self, index: u32) -> StrRef {
        StrRef::new(
            index,
            self.recs.get(index as usize).map_or(0, |r| r.generation),
        )
    }

    fn push(&mut self, data: StrData, len: u32, wide: bool) -> u32 {
        self.data_bytes += data_size(&data);
        if self.free.is_empty()
            && self.recs.has_absent_page()
            && let Some(page) = self.recs.first_absent_page()
            && self.recs.restore(page)
            && let Some((start, end)) = self.recs.page_range(page)
        {
            // Lowest first, as `trim` orders them.
            self.free.extend((start.max(1)..end).rev().map(|i| i as u32));
        }
        if let Some(index) = self.free.pop() {
            let rec = &mut self.recs[index as usize];
            rec.data = data;
            rec.len = len;
            rec.hash = 0;
            rec.atom = 0;
            rec.interned = false;
            rec.permanent = false;
            rec.wide = wide;
            return index;
        }
        let pushed = self.recs.len() < u32::MAX as usize
            && self.recs.push(StrRec {
                data,
                len,
                wide,
                ..StrRec::free_record(self.fresh_generation)
            });
        if !pushed {
            // Out of memory: record 0 is no string, so the reference made
            // from this is stale and stops the script.
            return 0;
        }
        (self.recs.len() - 1) as u32
    }

    fn alloc(&mut self, data: StrData) -> (StrRef, usize) {
        let len = match &data {
            StrData::Latin1(b) => b.len(),
            StrData::Wide(w) => w.len(),
            _ => 0,
        };
        if len == 0 {
            return (self.atom_ref(self.empty), 0);
        }
        let bytes = data_size(&data) + 40;
        let index = self.push(data, len.min(u32::MAX as usize) as u32, false);
        (self.atom_ref(index), bytes)
    }

    /// A new string and the bytes to charge for it.
    pub(crate) fn alloc_str(&mut self, text: &str) -> (StrRef, usize) {
        self.alloc(storage_of_str(text))
    }

    pub(crate) fn alloc_utf16(&mut self, units: &[u16]) -> (StrRef, usize) {
        self.alloc(storage_of_units(units))
    }

    pub(crate) fn alloc_latin1(&mut self, bytes: Vec<u8>) -> (StrRef, usize) {
        self.alloc(StrData::Latin1(bytes.into_boxed_slice()))
    }

    #[inline]
    pub(crate) fn length(&self, index: u32) -> u32 {
        self.recs.get(index as usize).map_or(0, |r| r.len)
    }

    /// The interned string of one code unit below 256.
    pub(crate) fn single(&mut self, unit: u8) -> u32 {
        let known = self.single[unit as usize];
        if known != 0 {
            return known;
        }
        let index = self.intern_data(StrData::Latin1(Box::new([unit])));
        self.recs[index as usize].permanent = true;
        self.single[unit as usize] = index;
        index
    }

    /// The concatenation of two records and the bytes to charge.
    pub(crate) fn concat(&mut self, a: u32, b: u32) -> (StrRef, usize) {
        let la = self.length(a);
        let lb = self.length(b);
        if la == 0 {
            return (self.atom_ref(b), 0);
        }
        if lb == 0 {
            return (self.atom_ref(a), 0);
        }
        let len = la.saturating_add(lb);
        if len >= ROPE_MIN {
            let wide = self.is_wide(a) || self.is_wide(b);
            let index = self.push(StrData::Rope(a, b), len, wide);
            return (self.atom_ref(index), 40);
        }
        // Both are short, hence flat.
        let data = match (&self.recs[a as usize].data, &self.recs[b as usize].data) {
            (StrData::Latin1(x), StrData::Latin1(y)) => {
                let mut out = Vec::with_capacity(len as usize);
                out.extend_from_slice(x);
                out.extend_from_slice(y);
                StrData::Latin1(out.into_boxed_slice())
            }
            _ => {
                let mut out = Vec::with_capacity(len as usize);
                out.extend(self.view(a).iter());
                out.extend(self.view(b).iter());
                StrData::Wide(out.into_boxed_slice())
            }
        };
        self.alloc(data)
    }

    fn is_wide(&self, index: u32) -> bool {
        match self.recs.get(index as usize) {
            Some(rec) => match rec.data {
                StrData::Wide(_) => true,
                StrData::Rope(..) => rec.wide,
                _ => false,
            },
            None => false,
        }
    }

    /// Replaces a rope by its flat content. Iterative: a rope built by a
    /// million `s += x` is a million records deep.
    pub(crate) fn flatten(&mut self, index: u32) {
        let Some(rec) = self.recs.get(index as usize) else {
            return;
        };
        if !matches!(rec.data, StrData::Rope(..)) {
            return;
        }
        let len = rec.len as usize;
        let mut stack = vec![index];
        let data = if rec.wide {
            let mut out: Vec<u16> = Vec::with_capacity(len);
            while let Some(i) = stack.pop() {
                match &self.recs[i as usize].data {
                    StrData::Rope(l, r) => {
                        stack.push(*r);
                        stack.push(*l);
                    }
                    StrData::Latin1(b) => out.extend(b.iter().map(|&u| u16::from(u))),
                    StrData::Wide(w) => out.extend_from_slice(w),
                    StrData::Free => {}
                }
            }
            StrData::Wide(out.into_boxed_slice())
        } else {
            let mut out: Vec<u8> = Vec::with_capacity(len);
            while let Some(i) = stack.pop() {
                match &self.recs[i as usize].data {
                    StrData::Rope(l, r) => {
                        stack.push(*r);
                        stack.push(*l);
                    }
                    StrData::Latin1(b) => out.extend_from_slice(b),
                    // Cannot happen (`wide` would be set); keep the length.
                    StrData::Wide(w) => out.extend(w.iter().map(|&u| u as u8)),
                    StrData::Free => {}
                }
            }
            StrData::Latin1(out.into_boxed_slice())
        };
        self.data_bytes += data_size(&data);
        let rec = &mut self.recs[index as usize];
        rec.data = data;
        rec.wide = false;
    }

    /// The units of a flat string. Call [`StringTable::flatten`] first; a
    /// rope reads as empty.
    #[inline]
    pub(crate) fn view(&self, index: u32) -> StrView<'_> {
        match self.recs.get(index as usize).map(|r| &r.data) {
            Some(StrData::Latin1(b)) => StrView::Latin1(b),
            Some(StrData::Wide(w)) => StrView::Wide(w),
            _ => StrView::Latin1(&[]),
        }
    }

    /// Flattens and views.
    #[inline]
    pub(crate) fn flat(&mut self, index: u32) -> StrView<'_> {
        self.flatten(index);
        self.view(index)
    }

    pub(crate) fn units(&mut self, index: u32) -> Vec<u16> {
        self.flat(index).to_vec()
    }

    pub(crate) fn lossy(&mut self, index: u32) -> String {
        match self.flat(index) {
            StrView::Latin1(b) => b.iter().map(|&u| u as char).collect(),
            StrView::Wide(w) => String::from_utf16_lossy(w),
        }
    }

    pub(crate) fn hash(&mut self, index: u32) -> u32 {
        let known = self.recs[index as usize].hash;
        if known != 0 {
            return known;
        }
        let hash = match self.flat(index) {
            StrView::Latin1(b) => hash_latin1(b),
            StrView::Wide(w) => hash_wide(w),
        };
        self.recs[index as usize].hash = hash;
        hash
    }

    /// Code-unit equality.
    pub(crate) fn equals(&mut self, a: u32, b: u32) -> bool {
        if a == b {
            return true;
        }
        let (ra, rb) = (&self.recs[a as usize], &self.recs[b as usize]);
        if ra.len != rb.len {
            return false;
        }
        if ra.atom != 0 && rb.atom != 0 {
            return ra.atom == rb.atom;
        }
        if ra.hash != 0 && rb.hash != 0 && ra.hash != rb.hash {
            return false;
        }
        self.flatten(a);
        self.flatten(b);
        match (self.view(a), self.view(b)) {
            (StrView::Latin1(x), StrView::Latin1(y)) => x == y,
            (StrView::Wide(x), StrView::Wide(y)) => x == y,
            _ => false,
        }
    }

    /// Lexicographic order of code units (the `<` of the language).
    pub(crate) fn compare(&mut self, a: u32, b: u32) -> Ordering {
        if a == b {
            return Ordering::Equal;
        }
        self.flatten(a);
        self.flatten(b);
        match (self.view(a), self.view(b)) {
            (StrView::Latin1(x), StrView::Latin1(y)) => x.cmp(y),
            (StrView::Wide(x), StrView::Wide(y)) => x.cmp(y),
            (x, y) => x.iter().cmp(y.iter()),
        }
    }

    /// The array index a string denotes, if it is the canonical decimal
    /// form of an integer from 0 to 2^32 - 2.
    pub(crate) fn array_index(&mut self, index: u32) -> Option<u32> {
        let rec = self.recs.get(index as usize)?;
        if rec.len == 0 || rec.len > 10 {
            return None;
        }
        // A short string is never a rope unless built from pieces below
        // the rope threshold, which is impossible; flatten anyway.
        let view = self.flat(index);
        let StrView::Latin1(bytes) = view else {
            return None;
        };
        parse_array_index(bytes)
    }

    // ----- interning -----

    fn intern_slot(&self, hash: u32, matches: impl Fn(&StrRec) -> bool) -> (usize, u32) {
        let mask = self.intern.len() - 1;
        let mut slot = hash as usize & mask;
        loop {
            let entry = self.intern[slot];
            if entry == 0 {
                return (slot, 0);
            }
            let rec = &self.recs[entry as usize];
            if rec.hash == hash && matches(rec) {
                return (slot, entry);
            }
            slot = (slot + 1) & mask;
        }
    }

    fn insert_interned(&mut self, slot: usize, index: u32, hash: u32) {
        let rec = &mut self.recs[index as usize];
        rec.hash = hash;
        rec.atom = index;
        rec.interned = true;
        self.intern[slot] = index;
        self.interned += 1;
        if self.interned * 2 > self.intern.len() {
            self.rebuild_intern(self.intern.len() * 2);
        }
    }

    fn rebuild_intern(&mut self, size: usize) {
        let mask = size - 1;
        let mut table = vec![0u32; size];
        for (index, rec) in self.recs.iter_present() {
            if rec.interned && !matches!(rec.data, StrData::Free) {
                let mut slot = rec.hash as usize & mask;
                while table[slot] != 0 {
                    slot = (slot + 1) & mask;
                }
                table[slot] = index as u32;
            }
        }
        self.intern = table;
    }

    /// The interned record with the content of `index` (possibly itself).
    pub(crate) fn intern(&mut self, index: u32) -> u32 {
        let known = self.recs[index as usize].atom;
        if known != 0 {
            return known;
        }
        let hash = self.hash(index);
        let (slot, found) = {
            let me = &self.recs[index as usize].data;
            self.intern_slot(hash, |rec| match (&rec.data, me) {
                (StrData::Latin1(x), StrData::Latin1(y)) => x == y,
                (StrData::Wide(x), StrData::Wide(y)) => x == y,
                _ => false,
            })
        };
        if found != 0 {
            self.recs[index as usize].atom = found;
            return found;
        }
        self.insert_interned(slot, index, hash);
        index
    }

    fn intern_data(&mut self, data: StrData) -> u32 {
        let hash = match &data {
            StrData::Latin1(b) => hash_latin1(b),
            StrData::Wide(w) => hash_wide(w),
            _ => 1,
        };
        let (slot, found) = self.intern_slot(hash, |rec| match (&rec.data, &data) {
            (StrData::Latin1(x), StrData::Latin1(y)) => x == y,
            (StrData::Wide(x), StrData::Wide(y)) => x == y,
            _ => false,
        });
        if found != 0 {
            return found;
        }
        let len = match &data {
            StrData::Latin1(b) => b.len(),
            StrData::Wide(w) => w.len(),
            _ => 0,
        };
        let index = self.push(data, len.min(u32::MAX as usize) as u32, false);
        self.insert_interned(slot, index, hash);
        index
    }

    /// The interned record for `text`, made if absent.
    pub(crate) fn intern_str(&mut self, text: &str) -> u32 {
        if text.is_ascii() {
            let bytes = text.as_bytes();
            let hash = hash_latin1(bytes);
            let (_, found) = self.intern_slot(
                hash,
                |rec| matches!(&rec.data, StrData::Latin1(x) if **x == *bytes),
            );
            if found != 0 {
                return found;
            }
        }
        self.intern_data(storage_of_str(text))
    }

    /// The interned record for the given code units, made if absent.
    pub(crate) fn intern_units(&mut self, units: &[u16]) -> u32 {
        self.intern_data(storage_of_units(units))
    }

    pub(crate) fn set_permanent(&mut self, index: u32) {
        if let Some(rec) = self.recs.get_mut(index as usize) {
            rec.permanent = true;
        }
    }

    // ----- collection -----

    /// The records a string keeps alive: the two halves of a rope and the
    /// interned twin it remembers.
    pub(crate) fn children(&self, index: u32) -> (u32, u32, u32) {
        match self.recs.get(index as usize) {
            Some(rec) => {
                let atom = if rec.atom != index { rec.atom } else { 0 };
                match rec.data {
                    StrData::Rope(l, r) => (l, r, atom),
                    _ => (0, 0, atom),
                }
            }
            None => (0, 0, 0),
        }
    }

    /// Frees every record `is_marked` rejects, except the permanent ones.
    /// Returns the number freed.
    pub(crate) fn sweep(&mut self, is_marked: impl Fn(usize) -> bool, give_back: bool) -> usize {
        // Allocation since the last sweep used the free records below the
        // lowest one left (the list is lowest last).
        let reach = if give_back {
            0
        } else {
            self.free.last().map_or(self.recs.len(), |&index| index as usize)
        };
        let mut freed = 0;
        let mut lost_interned = false;
        let pages = self.recs.page_count();
        let mut page_live = std::mem::take(&mut self.page_live);
        page_live.clear();
        page_live.resize(pages, 0);
        // The free list is made again in the same pass, in address order
        // (`trim` turns it round so that the lowest are reused first).
        self.free.clear();
        for (page, live) in page_live.iter_mut().enumerate() {
            let Some((start, end)) = self.recs.page_range(page) else {
                continue;
            };
            for index in start.max(1)..end {
                let rec = &mut self.recs[index];
                if matches!(rec.data, StrData::Free) {
                    self.free.push(index as u32);
                    continue;
                }
                if rec.permanent || is_marked(index) {
                    *live += 1;
                    continue;
                }
                self.data_bytes = self.data_bytes.saturating_sub(data_size(&rec.data));
                if rec.interned {
                    lost_interned = true;
                    self.interned -= 1;
                }
                rec.data = StrData::Free;
                rec.interned = false;
                rec.atom = 0;
                rec.hash = 0;
                rec.len = 0;
                rec.generation = rec.generation.wrapping_add(1);
                self.free.push(index as u32);
                freed += 1;
            }
        }
        self.page_live = page_live;
        if lost_interned {
            let size = (self.interned * 4).next_power_of_two().max(256);
            self.rebuild_intern(size);
        }
        self.trim(freed > 0, reach);
        freed
    }

    /// Cuts free records off the end of the table, gives back the pages
    /// whose records are all free (but for a few of the lowest), and orders
    /// the free list so that the lowest records are reused first (which
    /// keeps the live ones packed at the start, where the next trim can
    /// cut behind them).
    fn trim(&mut self, freed: bool, reach: usize) {
        if !freed {
            self.free.reverse();
            return;
        }
        let mut end = self.recs.len();
        while end > 1 {
            let page = (end - 1) >> PAGE_BITS;
            if !self.recs.page_present(page) {
                end = (page << PAGE_BITS).max(1);
                continue;
            }
            if !self.recs[end - 1].is_free() {
                break;
            }
            end -= 1;
        }
        if end < self.recs.len() {
            let highest = self.recs.highest_generation_from(end);
            self.fresh_generation = self.fresh_generation.max(highest).wrapping_add(1);
            self.recs.truncate(end);
            while self.free.last().is_some_and(|&index| index as usize >= end) {
                self.free.pop();
            }
        }
        // The sweep counted the live records of each page.
        let pages = self.recs.page_count();
        if self.page_live.len() >= pages {
            let live = &self.page_live;
            let used = live.iter().take(pages).filter(|&&n| n > 0).count();
            let release: Vec<usize> = (1..pages.saturating_sub(1))
                .filter(|&page| {
                    live[page] == 0 && page << PAGE_BITS >= reach && self.recs.page_present(page)
                })
                .skip(used / 8)
                .collect();
            if !release.is_empty() {
                self.recs.release_pages(&release);
                let recs = &self.recs;
                self.free
                    .retain(|&index| recs.page_present(index as usize >> PAGE_BITS));
            }
        }
        self.free.reverse();
        shrink_vec(&mut self.free);
    }

    /// Records in use after the last sweep (permanent ones included).
    pub(crate) fn live_records(&self) -> usize {
        self.page_live.iter().map(|&n| n as usize).sum()
    }

    #[inline]
    pub(crate) fn is_live(&self, index: usize) -> bool {
        self.recs
            .get(index)
            .is_some_and(|rec| !matches!(rec.data, StrData::Free))
    }

    #[inline]
    pub(crate) fn generation_of(&self, index: usize) -> Option<u16> {
        self.recs.get(index).map(|rec| rec.generation)
    }
}

/// Gives back the spare room of a vector that holds less than a quarter
/// of its capacity (and more than a little).
pub(crate) fn shrink_vec<T>(v: &mut Vec<T>) {
    if v.capacity() > 256 && v.len() < v.capacity() / 4 {
        v.shrink_to(v.len() + v.len() / 4);
    }
}

/// The canonical decimal form of an array index: no sign, no leading zero
/// (except "0" itself), at most 4294967294.
pub(crate) fn parse_array_index(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || bytes.len() > 10 {
        return None;
    }
    if bytes[0] == b'0' {
        return (bytes.len() == 1).then_some(0);
    }
    let mut value: u64 = 0;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        value = value * 10 + u64::from(b - b'0');
    }
    if value < u64::from(u32::MAX) {
        Some(value as u32)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_is_canonical() {
        let mut t = StringTable::new();
        let (a, _) = t.alloc_str("héllo");
        let (b, _) = t.alloc_utf16(&[0x68, 0xE9, 0x6C, 0x6C, 0x6F]);
        assert!(matches!(t.view(a.index), StrView::Latin1(_)));
        assert!(t.equals(a.index, b.index));
        let (c, _) = t.alloc_str("h\u{20AC}");
        assert!(matches!(t.view(c.index), StrView::Wide(_)));
        assert!(!t.equals(a.index, c.index));
        let (lone, _) = t.alloc_utf16(&[0xD800, 0x61]);
        assert_eq!(t.units(lone.index), vec![0xD800, 0x61]);
        assert_eq!(t.lossy(lone.index), "\u{FFFD}a");
        let (empty, _) = t.alloc_str("");
        assert_eq!(empty.index, t.empty);
    }

    #[test]
    fn ropes_flatten_in_order_and_deeply() {
        let mut t = StringTable::new();
        let (piece, _) = t.alloc_str("0123456789abcdef0123456789abcdef");
        let mut s = piece.index;
        for _ in 0..50_000 {
            s = t.concat(s, piece.index).0.index;
        }
        assert_eq!(t.length(s), 32 * 50_001);
        assert!(matches!(t.recs[s as usize].data, StrData::Rope(..)));
        let view = t.flat(s);
        assert_eq!(view.len(), 32 * 50_001);
        assert_eq!(view.at(32 * 50_000 + 10), Some(u16::from(b'a')));

        let (w, _) = t.alloc_str("\u{4E2D}\u{6587}");
        let (l, _) = t.alloc_str("this part is plain latin-1 text, long enough");
        let joined = t.concat(l.index, w.index).0.index;
        let joined = t.concat(joined, l.index).0.index;
        let units = t.units(joined);
        assert_eq!(units.len(), 44 + 2 + 44);
        assert_eq!(units[44], 0x4E2D);
        assert_eq!(units[46], u16::from(b't'));
        // Short concatenations are copied.
        let (x, _) = t.alloc_str("ab");
        let (y, _) = t.alloc_str("cd");
        let xy = t.concat(x.index, y.index).0.index;
        assert!(matches!(t.recs[xy as usize].data, StrData::Latin1(_)));
        assert_eq!(t.lossy(xy), "abcd");
    }

    #[test]
    fn interning() {
        let mut t = StringTable::new();
        let a = t.intern_str("length");
        assert_eq!(t.intern_str("length"), a);
        let (copy, _) = t.alloc_str("length");
        assert_ne!(copy.index, a);
        assert_eq!(t.intern(copy.index), a);
        // Remembered on the copy.
        assert_eq!(t.recs[copy.index as usize].atom, a);
        assert_eq!(t.intern_str("length"), a);
        let (fresh, _) = t.alloc_str("brand new");
        assert_eq!(t.intern(fresh.index), fresh.index);
        assert_eq!(t.intern_str("brand new"), fresh.index);
        let mut made = Vec::new();
        for i in 0..3000 {
            made.push(t.intern_str(&format!("name{i}")));
        }
        for (i, atom) in made.iter().enumerate() {
            assert_eq!(t.intern_str(&format!("name{i}")), *atom);
        }
        assert_eq!(t.intern_units(&[0x61]), t.single(0x61));
        let wide = t.intern_str("\u{03C0}");
        assert_eq!(t.intern_units(&[0x3C0]), wide);
    }

    #[test]
    fn array_indices() {
        for (text, expected) in [
            ("0", Some(0)),
            ("7", Some(7)),
            ("4294967294", Some(4294967294)),
            ("4294967295", None),
            ("4294967296", None),
            ("99999999999", None),
            ("01", None),
            ("-1", None),
            ("1.5", None),
            ("", None),
            ("1e3", None),
            (" 1", None),
        ] {
            assert_eq!(parse_array_index(text.as_bytes()), expected, "{text}");
        }
    }

    #[test]
    fn sweeping_frees_and_keeps_the_table_consistent() {
        let mut t = StringTable::new();
        let keep = t.intern_str("keep");
        let lose = t.intern_str("lose");
        let (plain, _) = t.alloc_str("plain");
        let single = t.single(b'x');
        let freed = t.sweep(|index| index == keep as usize, true);
        assert_eq!(freed, 2);
        assert!(t.is_live(keep as usize));
        assert!(!t.is_live(lose as usize));
        assert!(!t.is_live(plain.index as usize));
        assert!(t.is_live(single as usize));
        assert!(t.is_live(t.empty as usize));
        assert_eq!(t.intern_str("keep"), keep);
        // The slot is reused under a new generation.
        let again = t.intern_str("again");
        assert!(again == lose || again == plain.index);
        assert_ne!(t.atom_ref(plain.index).generation, plain.generation);
    }

    #[test]
    fn comparison_is_by_code_unit() {
        let mut t = StringTable::new();
        let (a, _) = t.alloc_str("a");
        let (b, _) = t.alloc_str("b");
        let (ab, _) = t.alloc_str("ab");
        let (wide, _) = t.alloc_utf16(&[0xD800]);
        let (bmp, _) = t.alloc_utf16(&[0xFF5E]);
        assert_eq!(t.compare(a.index, b.index), Ordering::Less);
        assert_eq!(t.compare(ab.index, a.index), Ordering::Greater);
        assert_eq!(t.compare(a.index, wide.index), Ordering::Less);
        // A lone high surrogate sorts below U+FF5E although its code point,
        // had it a partner, would be above.
        assert_eq!(t.compare(wide.index, bmp.index), Ordering::Less);
        assert_eq!(t.compare(b.index, b.index), Ordering::Equal);
    }
}
