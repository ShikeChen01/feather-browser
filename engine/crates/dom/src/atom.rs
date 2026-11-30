//! Interned names.
//!
//! Element and attribute names are stored as an [`Atom`], a 4-byte handle.
//! Names every document uses (`div`, `href`, `foreignObject`, ...) live in a
//! table compiled into the program and have a constant in this module, so the
//! parser can `match` on them. Any other name is interned per document by an
//! [`Interner`]; such an atom is only meaningful together with the document
//! that produced it.

use std::hash::{BuildHasher, RandomState};

#[path = "atom_table.rs"]
mod table;

pub use table::*;

/// An interned name. `Atom`s from the static table compare equal across
/// documents; dynamic ones belong to the [`Interner`] that created them.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct Atom(pub(crate) u32);

/// Number of names in the static table.
const STATIC_LEN: u32 = table::STATIC_NAMES.len() as u32;

impl Atom {
    /// Looks a name up in the static table only.
    pub fn from_static(name: &str) -> Option<Atom> {
        table::STATIC_NAMES
            .binary_search(&name)
            .ok()
            .map(|i| Atom(i as u32))
    }

    /// True when the atom comes from the static table.
    pub fn is_static(self) -> bool {
        self.0 < STATIC_LEN
    }

    /// The name, when the atom comes from the static table.
    pub fn as_static_str(self) -> Option<&'static str> {
        table::STATIC_NAMES.get(self.0 as usize).copied()
    }

    /// The raw index, usable as a dense key for static atoms.
    pub fn index(self) -> u32 {
        self.0
    }

    /// Number of atoms in the static table; every static atom's
    /// [`index`](Atom::index) is below this.
    pub const STATIC_COUNT: u32 = STATIC_LEN;
}

/// Interns the names that are not in the static table.
///
/// Names are kept once, in a single buffer; the lookup table holds only
/// indices and is keyed with a per-interner random seed.
pub struct Interner {
    /// All dynamic names, concatenated.
    buf: String,
    /// `(start, len)` of each dynamic name in `buf`.
    spans: Vec<(u32, u32)>,
    /// Open-addressing table: 0 is empty, otherwise `index into spans + 1`.
    slots: Vec<u32>,
    hasher: RandomState,
}

impl Default for Interner {
    fn default() -> Self {
        Self::new()
    }
}

impl Interner {
    pub fn new() -> Self {
        Interner {
            buf: String::new(),
            spans: Vec::new(),
            slots: Vec::new(),
            hasher: RandomState::new(),
        }
    }

    fn dynamic_str(&self, index: usize) -> &str {
        match self.spans.get(index) {
            Some(&(start, len)) => {
                let start = start as usize;
                self.buf.get(start..start + len as usize).unwrap_or("")
            }
            None => "",
        }
    }

    /// Finds the slot holding `name`, or the empty slot where it belongs.
    fn probe(&self, name: &str) -> (usize, Option<Atom>) {
        let mask = self.slots.len() - 1;
        let mut i = self.hasher.hash_one(name) as usize & mask;
        loop {
            let slot = self.slots[i];
            if slot == 0 {
                return (i, None);
            }
            if self.dynamic_str(slot as usize - 1) == name {
                return (i, Some(Atom(STATIC_LEN + slot - 1)));
            }
            i = (i + 1) & mask;
        }
    }

    /// Returns the atom for `name` if it is already known.
    pub fn get(&self, name: &str) -> Option<Atom> {
        if let Some(atom) = Atom::from_static(name) {
            return Some(atom);
        }
        if self.slots.is_empty() {
            return None;
        }
        self.probe(name).1
    }

    /// Returns the atom for `name`, adding it if needed.
    pub fn intern(&mut self, name: &str) -> Atom {
        if let Some(atom) = Atom::from_static(name) {
            return atom;
        }
        if self.slots.is_empty() {
            self.slots = vec![0; 16];
        }
        let (slot, found) = self.probe(name);
        if let Some(atom) = found {
            return atom;
        }
        let (Ok(start), Ok(len)) = (u32::try_from(self.buf.len()), u32::try_from(name.len()))
        else {
            return EMPTY;
        };
        let Ok(index) = u32::try_from(self.spans.len()) else {
            return EMPTY;
        };
        if start.checked_add(len).is_none() || index >= u32::MAX - STATIC_LEN - 1 {
            // More than 4 GiB of distinct names: give up on this one.
            return EMPTY;
        }
        self.buf.push_str(name);
        self.spans.push((start, len));
        self.slots[slot] = index + 1;
        if self.spans.len() * 2 > self.slots.len() {
            self.grow();
        }
        Atom(STATIC_LEN + index)
    }

    fn grow(&mut self) {
        let new_len = self.slots.len() * 2;
        self.slots = vec![0; new_len];
        let mask = new_len - 1;
        for index in 0..self.spans.len() {
            let mut i = self.hasher.hash_one(self.dynamic_str(index)) as usize & mask;
            while self.slots[i] != 0 {
                i = (i + 1) & mask;
            }
            self.slots[i] = index as u32 + 1;
        }
    }

    /// The name an atom stands for. An atom from another interner yields
    /// either some other name or the empty string, never a panic.
    pub fn resolve(&self, atom: Atom) -> &str {
        match atom.as_static_str() {
            Some(name) => name,
            None => self.dynamic_str((atom.0 - STATIC_LEN) as usize),
        }
    }

    /// Gives back unused capacity of the name buffer and span table (the
    /// lookup table keeps its size: it is sized for its load factor).
    pub fn shrink_to_fit(&mut self) {
        self.buf.shrink_to_fit();
        self.spans.shrink_to_fit();
    }

    /// Number of dynamically interned names.
    pub fn dynamic_len(&self) -> usize {
        self.spans.len()
    }

    /// Heap bytes held by the interner.
    pub fn heap_bytes(&self) -> usize {
        self.buf.capacity()
            + self.spans.capacity() * size_of::<(u32, u32)>()
            + self.slots.capacity() * size_of::<u32>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_table_is_sorted_and_unique() {
        for pair in table::STATIC_NAMES.windows(2) {
            assert!(pair[0] < pair[1], "{:?} !< {:?}", pair[0], pair[1]);
        }
        assert_eq!(table::STATIC_NAMES[0], "");
        assert_eq!(EMPTY, Atom(0));
    }

    #[test]
    fn static_lookup() {
        assert_eq!(Atom::from_static("div"), Some(DIV));
        assert_eq!(Atom::from_static("foreignObject"), Some(FOREIGN_OBJECT));
        assert_eq!(Atom::from_static("foreignobject"), Some(FOREIGNOBJECT));
        assert_eq!(Atom::from_static("no-such-name"), None);
        assert_eq!(DIV.as_static_str(), Some("div"));
        assert!(DIV.is_static());
    }

    #[test]
    fn dynamic_interning() {
        let mut interner = Interner::new();
        assert_eq!(interner.intern("div"), DIV);
        let a = interner.intern("my-element");
        let b = interner.intern("my-element");
        assert_eq!(a, b);
        assert!(!a.is_static());
        assert_eq!(interner.resolve(a), "my-element");
        assert_eq!(interner.get("my-element"), Some(a));
        assert_eq!(interner.get("other"), None);

        let atoms: Vec<Atom> = (0..1000)
            .map(|i| interner.intern(&format!("x-{i}")))
            .collect();
        for (i, atom) in atoms.iter().enumerate() {
            assert_eq!(interner.resolve(*atom), format!("x-{i}"));
            assert_eq!(interner.intern(&format!("x-{i}")), *atom);
        }
        assert_eq!(interner.dynamic_len(), 1001);
    }

    #[test]
    fn foreign_atom_does_not_panic() {
        let mut a = Interner::new();
        let b = Interner::new();
        let atom = a.intern("only-in-a");
        assert_eq!(b.resolve(atom), "");
    }
}
