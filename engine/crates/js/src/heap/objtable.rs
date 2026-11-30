//! The tables of object and string records, in pages that can be given
//! back.
//!
//! An [`ObjRef`](crate::value::ObjRef) is the index of a record, and that
//! index must never change while the object lives: every value, side
//! table and host table that names the object holds it. So the table
//! cannot be slid together the way the slot store is. Instead it is cut
//! into pages of `P` records behind a directory. A page whose records are
//! all free after a collection is dropped and its memory returned; the
//! indices it covered stay reserved (the directory entry is empty) until
//! the table needs them again, when the page is made anew, its records
//! with a generation above any they had, so stale references to them are
//! still told apart. Strings (`StrRef`) are kept the same way.
//!
//! After a program built a large structure and dropped it, the records
//! that survive are typically few and grouped (the ones made before and
//! the ones made after), so nearly every page of the structure empties
//! and goes. A page with even one live record stays: a scattered survivor
//! costs a page.
//!
//! Reading a record whose page is gone gives a free record, and writing
//! one writes a scratch record nobody reads: no index can panic.

use super::{GEN_SHIFT, ObjRec};

/// Records per page of the object table (4 KiB of object records).
pub(crate) const OBJECT_PAGE: usize = 256;
pub(crate) const PAGE_BITS: u32 = OBJECT_PAGE.trailing_zeros();

/// What a paged table holds.
pub(crate) trait Record: Sized {
    /// A free record with this generation.
    fn free_record(generation: u16) -> Self;
    fn generation(&self) -> u16;
    /// Free, and nothing keeps it (a page of such records can go).
    fn is_free(&self) -> bool;
}

impl Record for ObjRec {
    #[inline]
    fn free_record(generation: u16) -> ObjRec {
        ObjRec {
            shape: 0,
            slots: 0,
            elems: 0,
            meta: u32::from(generation) << GEN_SHIFT,
        }
    }

    #[inline]
    fn generation(&self) -> u16 {
        ObjRec::generation(self)
    }

    #[inline]
    fn is_free(&self) -> bool {
        self.kind_bits() == 0
    }
}

fn new_page<T: Record, const P: usize>(generation: u16) -> Option<Box<[T; P]>> {
    let mut records = Vec::new();
    records.try_reserve_exact(P).ok()?;
    records.extend((0..P).map(|_| T::free_record(generation)));
    records.into_boxed_slice().try_into().ok()
}

/// The table of object records.
pub(crate) type ObjTable = Table<ObjRec, OBJECT_PAGE>;

/// A table of records in pages of `P` records (a power of two) that can
/// be given back.
pub(crate) struct Paged<T: Record, const P: usize> {
    /// `None`: a page given back; its records are all free.
    pages: Vec<Option<Box<[T; P]>>>,
    /// For each page given back, the generation its records get when it is
    /// made again (one above the highest they had).
    page_gens: Vec<u16>,
    /// Number of records (the index space). The records of the last page
    /// from here on are free and not counted.
    len: usize,
    /// Pages present.
    resident: usize,
    /// Pages given back.
    absent: usize,
    /// What a read of a record of an absent page gives.
    free: T,
    /// What a write to a record of an absent page lands on.
    scratch: T,
}

impl<T: Record, const P: usize> Paged<T, P> {
    const BITS: u32 = P.trailing_zeros();
    const MASK: usize = P - 1;

    pub(crate) fn new() -> Paged<T, P> {
        Paged {
            pages: Vec::new(),
            page_gens: Vec::new(),
            len: 0,
            resident: 0,
            absent: 0,
            free: T::free_record(0),
            scratch: T::free_record(0),
        }
    }

    /// The index space: every record has an index below this.
    #[inline(always)]
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// Records held in memory (present pages).
    pub(crate) fn resident_records(&self) -> usize {
        self.resident * P
    }

    /// Bytes of the directory.
    pub(crate) fn directory_bytes(&self) -> usize {
        self.pages.capacity() * std::mem::size_of::<Option<Box<[T; P]>>>()
            + self.page_gens.capacity() * 2
    }

    #[inline(always)]
    pub(crate) fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        match self.pages.get_mut(index >> Self::BITS) {
            Some(Some(page)) => Some(&mut page[index & Self::MASK]),
            _ => None,
        }
    }

    #[inline(always)]
    pub(crate) fn get(&self, index: usize) -> Option<&T> {
        match self.pages.get(index >> Self::BITS) {
            Some(Some(page)) => Some(&page[index & Self::MASK]),
            _ => None,
        }
    }

    /// Whether page `page` is present.
    #[inline]
    pub(crate) fn page_present(&self, page: usize) -> bool {
        matches!(self.pages.get(page), Some(Some(_)))
    }

    /// Number of pages in the directory, present or not.
    pub(crate) fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Appends a record. False when no memory could be had for it.
    pub(crate) fn push(&mut self, rec: T) -> bool {
        let page = self.len >> Self::BITS;
        if page >= self.pages.len() {
            if self.pages.try_reserve(1).is_err() || self.page_gens.try_reserve(1).is_err() {
                return false;
            }
            let Some(fresh) = new_page::<T, P>(0) else {
                return false;
            };
            self.pages.push(Some(fresh));
            self.page_gens.push(0);
            self.resident += 1;
        }
        // The last page is present: it holds a live record (`release`
        // refuses it) or was just made.
        let Some(Some(records)) = self.pages.get_mut(page) else {
            return false;
        };
        records[self.len & Self::MASK] = rec;
        self.len += 1;
        true
    }

    /// Drops the records from `len` on (all free). Pages past the end go.
    pub(crate) fn truncate(&mut self, len: usize) {
        if len >= self.len {
            return;
        }
        let keep = len.div_ceil(P);
        for page in self.pages.iter().skip(keep) {
            match page {
                Some(_) => self.resident -= 1,
                None => self.absent -= 1,
            }
        }
        self.pages.truncate(keep);
        self.page_gens.truncate(keep);
        self.len = len;
        if self.pages.capacity() > 64 && self.pages.len() < self.pages.capacity() / 4 {
            self.pages.shrink_to(self.pages.len() + self.pages.len() / 4);
            self.page_gens
                .shrink_to(self.page_gens.len() + self.page_gens.len() / 4);
        }
    }

    /// The records of page `page` (the part below `len`), if present.
    pub(crate) fn page(&self, page: usize) -> Option<&[T]> {
        let records = self.pages.get(page)?.as_deref()?;
        let end = self.len.saturating_sub(page << Self::BITS).min(P);
        records.get(..end)
    }

    /// Gives page `page` back: every record of it must be free, and it
    /// must not be the last. Its records get a generation above all of
    /// theirs when it is made again.
    pub(crate) fn release(&mut self, page: usize) {
        if page + 1 >= self.pages.len() {
            return;
        }
        let Some(records) = self.pages.get_mut(page).and_then(Option::take) else {
            return;
        };
        let highest = records.iter().map(T::generation).max().unwrap_or(0);
        self.page_gens[page] = highest.wrapping_add(1);
        self.resident -= 1;
        self.absent += 1;
    }

    /// Makes page `page` (given back earlier) present again, its records
    /// free. False when there is no memory for it.
    pub(crate) fn restore(&mut self, page: usize) -> bool {
        if page >= self.pages.len() || self.pages[page].is_some() {
            return false;
        }
        let Some(fresh) = new_page::<T, P>(self.page_gens[page]) else {
            return false;
        };
        self.pages[page] = Some(fresh);
        self.resident += 1;
        self.absent -= 1;
        true
    }

    /// The highest generation of the records from `from` on, counting the
    /// generation the records of an absent page get next (less one).
    pub(crate) fn highest_generation_from(&self, from: usize) -> u16 {
        let mut highest = 0u16;
        for page in (from >> Self::BITS)..self.pages.len() {
            match self.page(page) {
                Some(records) => {
                    let skip = from.saturating_sub(page << Self::BITS);
                    for rec in records.iter().skip(skip) {
                        highest = highest.max(rec.generation());
                    }
                }
                None => highest = highest.max(self.page_gens[page].wrapping_sub(1)),
            }
        }
        highest
    }

    /// Whether some page was given back.
    #[inline(always)]
    pub(crate) fn has_absent_page(&self) -> bool {
        self.absent > 0
    }

    /// The lowest page that was given back.
    pub(crate) fn first_absent_page(&self) -> Option<usize> {
        if self.absent == 0 {
            return None;
        }
        self.pages.iter().position(Option::is_none)
    }

    /// Every record, with its index (absent pages skipped).
    pub(crate) fn iter_present(&self) -> impl Iterator<Item = (usize, &T)> {
        (0..self.pages.len()).flat_map(move |page| {
            self.page(page)
                .unwrap_or(&[])
                .iter()
                .enumerate()
                .map(move |(at, rec)| ((page << Self::BITS) + at, rec))
        })
    }
}

impl<T: Record, const P: usize> std::ops::Index<usize> for Paged<T, P> {
    type Output = T;

    #[inline(always)]
    fn index(&self, index: usize) -> &T {
        match self.pages.get(index >> Self::BITS) {
            Some(Some(page)) => &page[index & Self::MASK],
            _ => &self.free,
        }
    }
}

impl<T: Record, const P: usize> std::ops::IndexMut<usize> for Paged<T, P> {
    #[inline(always)]
    fn index_mut(&mut self, index: usize) -> &mut T {
        match self.pages.get_mut(index >> Self::BITS) {
            Some(Some(page)) => &mut page[index & Self::MASK],
            _ => {
                self.scratch = T::free_record(0);
                &mut self.scratch
            }
        }
    }
}

/// A record table: one flat vector while nothing was given back (the
/// fast case: a read is a bounds check and a load, as for a vector), pages
/// behind a directory once a collection found enough of it free to be
/// worth returning, and flat again when every page given back was needed
/// again. In paged mode the vector is empty, so every access misses it
/// and goes to the pages, out of line.
pub(crate) struct Table<T: Record, const P: usize> {
    flat: Vec<T>,
    paged: Paged<T, P>,
    is_paged: bool,
    /// What a read outside the table gives (no index panics).
    free: T,
    /// What a write outside the table lands on.
    scratch: T,
}

/// Turn pages only when this many bytes of records would go back.
const RELEASE_MIN_BYTES: usize = 256 << 10;

impl<T: Record, const P: usize> Table<T, P> {
    const BITS: u32 = P.trailing_zeros();

    pub(crate) fn new() -> Table<T, P> {
        Table {
            flat: Vec::new(),
            paged: Paged::new(),
            is_paged: false,
            free: T::free_record(0),
            scratch: T::free_record(0),
        }
    }

    #[inline(always)]
    pub(crate) fn len(&self) -> usize {
        if self.is_paged {
            self.paged.len()
        } else {
            self.flat.len()
        }
    }

    /// Records held in memory.
    pub(crate) fn resident_records(&self) -> usize {
        if self.is_paged {
            self.paged.resident_records()
        } else {
            self.flat.capacity()
        }
    }

    pub(crate) fn directory_bytes(&self) -> usize {
        if self.is_paged {
            self.paged.directory_bytes()
        } else {
            0
        }
    }

    #[inline(always)]
    pub(crate) fn get(&self, index: usize) -> Option<&T> {
        match self.flat.get(index) {
            Some(rec) => Some(rec),
            None => self.get_paged(index),
        }
    }

    #[inline(never)]
    fn get_paged(&self, index: usize) -> Option<&T> {
        if self.is_paged {
            self.paged.get(index)
        } else {
            None
        }
    }

    #[inline(always)]
    pub(crate) fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        if self.is_paged {
            return self.get_mut_paged(index);
        }
        self.flat.get_mut(index)
    }

    #[inline(never)]
    fn get_mut_paged(&mut self, index: usize) -> Option<&mut T> {
        self.paged.get_mut(index)
    }

    pub(crate) fn page_count(&self) -> usize {
        if self.is_paged {
            self.paged.page_count()
        } else {
            self.flat.len().div_ceil(P)
        }
    }

    pub(crate) fn page_present(&self, page: usize) -> bool {
        if self.is_paged {
            self.paged.page_present(page)
        } else {
            page << Self::BITS < self.flat.len()
        }
    }

    pub(crate) fn page(&self, page: usize) -> Option<&[T]> {
        if self.is_paged {
            return self.paged.page(page);
        }
        let start = page << Self::BITS;
        self.flat
            .get(start..(start + P).min(self.flat.len()))
            .filter(|r| !r.is_empty())
    }

    #[inline]
    pub(crate) fn page_range(&self, page: usize) -> Option<(usize, usize)> {
        let count = self.page(page)?.len();
        Some((page << Self::BITS, (page << Self::BITS) + count))
    }

    pub(crate) fn can_push(&self) -> bool {
        self.len() < u32::MAX as usize
    }

    pub(crate) fn push(&mut self, rec: T) -> bool {
        if self.is_paged {
            return self.paged.push(rec);
        }
        if self.flat.try_reserve(1).is_err() {
            return false;
        }
        self.flat.push(rec);
        true
    }

    pub(crate) fn truncate(&mut self, len: usize) {
        if self.is_paged {
            self.paged.truncate(len);
            return;
        }
        self.flat.truncate(len);
        if self.flat.capacity() > 256 && self.flat.len() < self.flat.capacity() / 4 {
            self.flat.shrink_to(self.flat.len() + self.flat.len() / 4);
        }
    }

    pub(crate) fn highest_generation_from(&self, from: usize) -> u16 {
        if self.is_paged {
            return self.paged.highest_generation_from(from);
        }
        self.flat
            .iter()
            .skip(from)
            .map(T::generation)
            .max()
            .unwrap_or(0)
    }

    #[inline(always)]
    pub(crate) fn has_absent_page(&self) -> bool {
        self.is_paged && self.paged.has_absent_page()
    }

    pub(crate) fn first_absent_page(&self) -> Option<usize> {
        if self.is_paged {
            self.paged.first_absent_page()
        } else {
            None
        }
    }

    pub(crate) fn restore(&mut self, page: usize) -> bool {
        self.is_paged && self.paged.restore(page)
    }

    /// Gives back the pages listed (sorted; every record of each is free;
    /// never the first or the last page). A flat table turns into pages for
    /// it only when that returns enough; a paged table whose pages are all
    /// present again turns flat.
    pub(crate) fn release_pages(&mut self, pages: &[usize]) {
        if !self.is_paged {
            let bytes = pages.len() * P * std::mem::size_of::<T>();
            if bytes < RELEASE_MIN_BYTES || pages.len() * P * 4 < self.flat.len() {
                return;
            }
            let recs = std::mem::take(&mut self.flat);
            match Paged::from_vec(recs, pages) {
                Ok(paged) => {
                    self.paged = paged;
                    self.is_paged = true;
                }
                Err(recs) => self.flat = recs,
            }
            return;
        }
        for &page in pages {
            if page > 0 {
                self.paged.release(page);
            }
        }
        if !self.paged.has_absent_page() {
            let paged = std::mem::replace(&mut self.paged, Paged::new());
            match paged.into_vec() {
                Ok(recs) => {
                    self.flat = recs;
                    self.is_paged = false;
                }
                Err(paged) => self.paged = paged,
            }
        }
    }

    pub(crate) fn iter_present(&self) -> impl Iterator<Item = (usize, &T)> {
        let paged = self.is_paged.then(|| self.paged.iter_present());
        let flat = (!self.is_paged).then(|| self.flat.iter().enumerate());
        paged.into_iter().flatten().chain(flat.into_iter().flatten())
    }

    /// Whether the table is in pages (for tests and reports).
    #[allow(dead_code)]
    pub(crate) fn is_paged(&self) -> bool {
        self.is_paged
    }

    #[inline(never)]
    fn index_mut_slow(&mut self, index: usize) -> &mut T {
        if self.is_paged
            && let Some(rec) = self.paged.get_mut(index)
        {
            return rec;
        }
        self.scratch = T::free_record(0);
        &mut self.scratch
    }
}

impl<T: Record, const P: usize> std::ops::Index<usize> for Table<T, P> {
    type Output = T;

    #[inline(always)]
    fn index(&self, index: usize) -> &T {
        match self.flat.get(index) {
            Some(rec) => rec,
            None => self.get_paged(index).unwrap_or(&self.free),
        }
    }
}

impl<T: Record, const P: usize> std::ops::IndexMut<usize> for Table<T, P> {
    #[inline(always)]
    fn index_mut(&mut self, index: usize) -> &mut T {
        if !self.is_paged && index < self.flat.len() {
            return &mut self.flat[index];
        }
        self.index_mut_slow(index)
    }
}

impl<T: Record, const P: usize> Paged<T, P> {
    /// The records of a flat table, in pages, but for the pages listed
    /// (sorted, all their records free), which are left out. Gives the
    /// vector back when memory for the pages cannot be had.
    fn from_vec(recs: Vec<T>, absent: &[usize]) -> Result<Paged<T, P>, Vec<T>> {
        let count = recs.len().div_ceil(P);
        let mut paged = Paged::new();
        if paged.pages.try_reserve_exact(count).is_err()
            || paged.page_gens.try_reserve_exact(count).is_err()
        {
            return Err(recs);
        }
        let mut skip = absent.iter().copied().peekable();
        for page in 0..count {
            if skip.peek() == Some(&page) {
                skip.next();
                let start = page * P;
                let highest = recs
                    .get(start..(start + P).min(recs.len()))
                    .unwrap_or(&[])
                    .iter()
                    .map(T::generation)
                    .max()
                    .unwrap_or(0);
                paged.pages.push(None);
                paged.page_gens.push(highest.wrapping_add(1));
                paged.absent += 1;
                continue;
            }
            let Some(fresh) = new_page::<T, P>(0) else {
                return Err(recs);
            };
            paged.pages.push(Some(fresh));
            paged.page_gens.push(0);
            paged.resident += 1;
        }
        paged.len = recs.len();
        for (index, rec) in recs.into_iter().enumerate() {
            if let Some(Some(page)) = paged.pages.get_mut(index / P) {
                page[index % P] = rec;
            }
        }
        Ok(paged)
    }

    /// Every page present: the records as one vector. Gives the pages
    /// back when memory for the vector cannot be had.
    fn into_vec(self) -> Result<Vec<T>, Paged<T, P>> {
        if self.absent > 0 {
            return Err(self);
        }
        let mut recs = Vec::new();
        if recs.try_reserve_exact(self.len).is_err() {
            return Err(self);
        }
        let len = self.len;
        for page in self.pages.into_iter().flatten() {
            let page: Box<[T]> = page;
            recs.extend(page.into_vec());
        }
        recs.truncate(len);
        Ok(recs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: usize = OBJECT_PAGE;

    fn rec(shape: u32, generation: u16) -> ObjRec {
        ObjRec {
            shape,
            slots: 0,
            elems: 0,
            meta: 1 | u32::from(generation) << GEN_SHIFT,
        }
    }

    #[test]
    fn pages_come_and_go_and_indices_stay() {
        let mut t: Paged<ObjRec, PAGE> = Paged::new();
        for i in 0..(3 * PAGE + 5) {
            assert!(t.push(rec(i as u32, 7)));
        }
        assert_eq!(t.len(), 3 * PAGE + 5);
        assert_eq!(t.resident_records(), 4 * PAGE);
        assert_eq!(t[PAGE + 3].shape, (PAGE + 3) as u32);
        for i in PAGE..2 * PAGE {
            t[i] = ObjRec::free_record(9);
        }
        t.release(1);
        assert_eq!(t.resident_records(), 3 * PAGE);
        assert!(t.get(PAGE + 3).is_none());
        assert_eq!(t[PAGE + 3].kind_bits(), 0);
        t[PAGE + 3].shape = 5;
        assert_eq!(t[PAGE + 3].shape, 0);
        assert_eq!(t[2 * PAGE].shape, (2 * PAGE) as u32);
        assert_eq!(t.first_absent_page(), Some(1));
        // The last page is never given back.
        t.release(3);
        assert_eq!(t.resident_records(), 3 * PAGE);
        assert!(t.restore(1));
        assert_eq!(t[PAGE + 3].generation(), 10);
        assert_eq!(t.iter_present().count(), 3 * PAGE + 5);
        t.truncate(PAGE + 1);
        assert_eq!(t.page_count(), 2);
        assert_eq!(t.resident_records(), 2 * PAGE);
        assert!(t.push(rec(1, 1)));
        assert_eq!(t.len(), PAGE + 2);
        assert_eq!(t[PAGE + 1].shape, 1);
    }

    #[test]
    fn a_table_turns_paged_for_a_big_free_and_flat_again() {
        let mut t = ObjTable::new();
        let n = 200 * PAGE;
        for i in 0..n {
            assert!(t.push(rec(i as u32, 3)));
        }
        assert!(!t.is_paged());
        // Too little to be worth pages.
        t.release_pages(&[1, 2]);
        assert!(!t.is_paged());
        for i in PAGE..(n - PAGE) {
            t[i] = ObjRec::free_record(4);
        }
        let empty: Vec<usize> = (1..199).collect();
        t.release_pages(&empty);
        assert!(t.is_paged());
        assert_eq!(t.resident_records(), 2 * PAGE);
        assert_eq!(t.len(), n);
        assert_eq!(t[n - 1].shape, (n - 1) as u32);
        assert_eq!(t[3].shape, 3);
        assert!(t.get(5 * PAGE).is_none());
        for page in 1..199 {
            assert_eq!(t.first_absent_page(), Some(page));
            assert!(t.restore(page));
        }
        assert_eq!(t[5 * PAGE].generation(), 5);
        assert!(t.is_paged());
        t.release_pages(&[]);
        assert!(!t.is_paged());
        assert_eq!(t.len(), n);
        assert_eq!(t[n - 1].shape, (n - 1) as u32);
        assert_eq!(t[5 * PAGE].generation(), 5);
    }
}
