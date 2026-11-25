//! Experiment behind `DESIGN.md`, "Garbage collection": how long does a full
//! mark-and-sweep take over a heap addressed by indices, in safe Rust?
//!
//! ```text
//! cargo run -p feather-js --release --example gc_spike --target-dir target/js
//! ```
//!
//! The heap is laid out the way the design proposes: an 8-byte record per
//! object in one vector, property slots of 8 bytes each in another, one mark
//! bit per object in a third. A reference is the index of a record inside a
//! NaN-boxed value. Each object here has four slots (40 bytes with its
//! record), two of which may refer to other objects. The object graph is a
//! random tree, every object hung on an earlier one chosen at random, with
//! one reference in twenty cut afterwards so that part of the heap is
//! garbage. References therefore have no locality, a pessimistic picture of
//! a real heap, where neighbours tend to be allocated together.
//!
//! This is a measuring device, not the beginning of the collector.

use std::time::Instant;

const SLOTS: usize = 4;
/// Top 16 bits of a boxed reference to an object; the low 32 bits index it.
const TAG_OBJECT: u64 = 0xFFFB << 48;
const TAG_INT: u64 = 0xFFF8 << 48;

#[derive(Clone, Copy)]
struct Record {
    /// Hidden class of the object; unused here, but part of the size.
    _shape: u32,
    /// Index of the object's first slot.
    slots: u32,
}

const _: () = assert!(std::mem::size_of::<Record>() == 8);

struct Heap {
    records: Vec<Record>,
    slots: Vec<u64>,
    marks: Vec<u64>,
    free: Vec<u32>,
}

/// xorshift: reproducible and cheap.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }
}

impl Heap {
    fn build(objects: usize) -> Heap {
        let mut heap = Heap {
            records: Vec::with_capacity(objects),
            slots: Vec::with_capacity(objects * SLOTS),
            marks: vec![0; objects.div_ceil(64)],
            free: Vec::new(),
        };
        let mut random = Random(0x9E37_79B9_7F4A_7C15);
        for index in 0..objects {
            heap.records.push(Record {
                _shape: (index % 50) as u32,
                slots: (index * SLOTS) as u32,
            });
            // Two slots that may come to hold references, an integer, a double.
            heap.slots.push(TAG_INT | 1);
            heap.slots.push(TAG_INT | 2);
            heap.slots.push(TAG_INT | index as u32 as u64);
            heap.slots.push((index as f64 * 0.5).to_bits());
            // Hang the new object on an earlier one with a free reference
            // slot (half of all such slots stay free, so this ends quickly).
            if index > 0 {
                loop {
                    let slot = random.below(index) * SLOTS + random.below(2);
                    if heap.slots[slot] >> 48 != TAG_OBJECT >> 48 {
                        heap.slots[slot] = TAG_OBJECT | index as u64;
                        break;
                    }
                }
            }
        }
        // Cut one reference in twenty. What hung on it becomes garbage:
        // about half of the heap, since the tree is some fourteen levels deep.
        for index in 0..objects {
            for slot in index * SLOTS..index * SLOTS + 2 {
                if random.below(20) == 0 {
                    heap.slots[slot] = TAG_INT;
                }
            }
        }
        heap
    }

    /// Marks everything reachable from `roots`; returns how many objects.
    fn mark(&mut self, roots: &[u32]) -> usize {
        let mut pending: Vec<u32> = Vec::new();
        let mut live = 0;
        let visit = |marks: &mut Vec<u64>, pending: &mut Vec<u32>, object: u32| {
            let word = &mut marks[(object / 64) as usize];
            let bit = 1u64 << (object % 64);
            if *word & bit == 0 {
                *word |= bit;
                pending.push(object);
            }
        };
        for &root in roots {
            visit(&mut self.marks, &mut pending, root);
        }
        while let Some(object) = pending.pop() {
            live += 1;
            let first = self.records[object as usize].slots as usize;
            for &value in &self.slots[first..first + SLOTS] {
                if value >> 48 == TAG_OBJECT >> 48 {
                    visit(&mut self.marks, &mut pending, value as u32);
                }
            }
        }
        live
    }

    /// Puts every unmarked object on the free list and clears the marks;
    /// returns how many were freed.
    fn sweep(&mut self) -> usize {
        self.free.clear();
        for (index, word) in self.marks.iter_mut().enumerate() {
            let mut dead = !*word;
            *word = 0;
            while dead != 0 {
                let object = index * 64 + dead.trailing_zeros() as usize;
                if object < self.records.len() {
                    self.free.push(object as u32);
                }
                dead &= dead - 1;
            }
        }
        self.free.len()
    }
}

fn main() {
    println!("full mark-and-sweep, best of 5; 40 bytes per object");
    println!(
        "{:>9} {:>8} {:>8} {:>6} {:>9} {:>9} {:>12} {:>11}",
        "objects",
        "heap MB",
        "live MB",
        "live%",
        "mark ms",
        "sweep ms",
        "ns/live obj",
        "ms/live MB"
    );
    for objects in [25_000usize, 250_000, 1_000_000, 4_000_000] {
        let mut heap = Heap::build(objects);
        let megabytes = (objects * (8 + SLOTS * 8)) as f64 / (1024.0 * 1024.0);
        let mut best_mark = f64::INFINITY;
        let mut best_sweep = f64::INFINITY;
        let mut live = 0;
        for _ in 0..5 {
            let started = Instant::now();
            live = std::hint::black_box(heap.mark(&[0]));
            best_mark = best_mark.min(started.elapsed().as_secs_f64());
            let started = Instant::now();
            let freed = std::hint::black_box(heap.sweep());
            best_sweep = best_sweep.min(started.elapsed().as_secs_f64());
            assert_eq!(live + freed, objects);
        }
        let live_megabytes = megabytes * live as f64 / objects as f64;
        println!(
            "{:>9} {:>8.1} {:>8.1} {:>5.0}% {:>9.2} {:>9.2} {:>12.1} {:>11.2}",
            objects,
            megabytes,
            live_megabytes,
            live as f64 * 100.0 / objects as f64,
            best_mark * 1e3,
            best_sweep * 1e3,
            best_mark * 1e9 / live as f64,
            (best_mark + best_sweep) * 1e3 / live_megabytes,
        );
    }
}
