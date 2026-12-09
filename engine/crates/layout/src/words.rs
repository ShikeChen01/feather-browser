//! Where the pieces of a line of text are drawn.
//!
//! The line breaker cuts text into pieces at break opportunities (a word
//! and the spaces after it, mostly). Pieces of one text box that follow
//! each other on a line are joined into one fragment, so a line of text is
//! one fragment, one [`Cmd::Text`] and one hit-test record, not one of each
//! per word.
//!
//! The drawing layer shapes a run of text with kerning that reaches across
//! spaces (Times New Roman and Arial kern a space against the letter after
//! it), while layout measures words apart and adds justification to every
//! space. So a joined run is still drawn piece by piece (and a stretched
//! one word by word), each exactly where it was drawn when every piece was
//! a fragment of its own: while laying out, `Tree::joins` records where
//! each joined piece starts, computed and moved by the same arithmetic as
//! a fragment's left edge; when the display list is made, [`Words`] keeps
//! for every drawn unit of a run its byte offset (`u16`) and left edge
//! (`f32`), six bytes, beside the list.
//!
//! A run drawn as one unit at its own left edge has no record.

use crate::layout::Frag;
use crate::paint::{Cmd, DisplayList};
use crate::tree::Tree;

/// The longest fragment pieces are joined into, in bytes: offsets inside
/// a run fit in a `u16`.
pub(crate) const MAX_RUN: u32 = u16::MAX as u32;

/// Where a piece joined to a text fragment starts.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Join {
    /// The fragment's `start`: the joins of one fragment follow each other
    /// from the one its `joins` names, while they have its start.
    pub owner: u32,
    /// The piece's first byte, from the fragment's start.
    pub at: u32,
    /// The piece's left edge, as the fragment's `x`.
    pub x: f32,
}

/// The joins of `frag`.
fn joins_of<'a>(joins: &'a [Join], frag: &Frag) -> &'a [Join] {
    if frag.joins == 0 {
        return &[];
    }
    let first = frag.joins as usize - 1;
    let rest = joins.get(first..).unwrap_or(&[]);
    let count = rest
        .iter()
        .take_while(|join| join.owner == frag.start)
        .count();
    &rest[..count]
}

/// Moves the joins of `frag` by `dx`, as the fragment was moved.
pub(crate) fn shift(joins: &mut [Join], frag: &Frag, dx: f32) {
    if frag.joins == 0 {
        return;
    }
    let first = frag.joins as usize - 1;
    if let Some(rest) = joins.get_mut(first..) {
        for join in rest.iter_mut().take_while(|join| join.owner == frag.start) {
            join.x += dx;
        }
    }
}

/// The drawing command of a fragment of text without letter spacing: one
/// [`Cmd::Text`], and where its pieces go when there is more than one or
/// it is stretched (justified, `word-spacing`): then every word goes where
/// layout put it. Called by the painter.
pub(crate) fn fragment(
    tree: &Tree,
    list: &mut DisplayList,
    frag: &Frag,
    font: u32,
    color: feather_gfx::Color,
    stretched: bool,
) {
    let start = frag.start as usize;
    let Some(text) = tree.text.get(start..start + frag.len as usize) else {
        return;
    };
    list.cmds.push(Cmd::Text {
        font,
        start: frag.start,
        len: frag.len,
        x: frag.x,
        baseline: frag.baseline,
        color,
    });
    let joins = joins_of(&tree.joins, frag);
    if joins.is_empty() && !stretched {
        return;
    }
    let units_from = list.words.xs.len();
    // The pieces: what each would have been as a fragment of its own.
    let piece_starts = std::iter::once((0usize, frag.x))
        .chain(joins.iter().map(|join| (join.at as usize, join.x)));
    let piece_ends = joins
        .iter()
        .map(|join| join.at as usize)
        .chain(std::iter::once(text.len()));
    let mut chars_before = 0usize;
    for ((from, x), to) in piece_starts.zip(piece_ends) {
        let Some(piece) = text.get(from..to.max(from)) else {
            break;
        };
        if !stretched {
            list.words.push(from, x);
            continue;
        }
        // Word by word, as the drawing layer knows nothing of spacing.
        let mut x = x;
        let mut in_word = false;
        for (offset, ch) in piece.char_indices() {
            let advance = tree
                .advances
                .get(frag.adv as usize + chars_before)
                .copied()
                .unwrap_or(0.0);
            chars_before += 1;
            if ch == ' ' {
                in_word = false;
                x += advance;
                x += frag.justify;
            } else {
                if !in_word {
                    in_word = true;
                    list.words.push(from + offset, x);
                }
                x += advance;
            }
        }
    }
    list.words.end_run(units_from, frag);
}

/// The places of the pieces of runs drawn in more than one piece.
#[derive(Default)]
pub(crate) struct Words {
    /// One per run, sorted by `start` once the list is finished.
    runs: Vec<Run>,
    /// For every unit of every run: its first byte, from the run's start.
    offsets: Vec<u16>,
    /// And its left edge in page coordinates.
    xs: Vec<f32>,
}

#[derive(Clone, Copy, Debug)]
struct Run {
    /// The run's text, as in its [`Cmd::Text`].
    start: u32,
    len: u16,
    /// How many units it has, from `first` in `offsets` and `xs`.
    units: u16,
    first: u32,
    /// Its advance, as its fragment's width.
    width: f32,
}

impl Words {
    fn push(&mut self, offset: usize, x: f32) {
        self.offsets
            .push(offset.min(usize::from(u16::MAX)) as u16);
        self.xs.push(x);
    }

    /// Keeps the units pushed since `from` as the run of `frag`, unless
    /// they say no more than the command does (one unit at its start).
    fn end_run(&mut self, from: usize, frag: &Frag) {
        let units = self.xs.len() - from;
        let plain = units == 0
            || (units == 1 && self.offsets[from] == 0 && self.xs[from] == frag.x);
        if plain || frag.len > MAX_RUN || units > usize::from(u16::MAX) {
            self.offsets.truncate(from);
            self.xs.truncate(from);
            return;
        }
        self.runs.push(Run {
            start: frag.start,
            len: frag.len as u16,
            units: units as u16,
            first: from as u32,
            width: frag.w,
        });
    }

    /// Sorts the runs for [`Words::get`] and gives back spare room.
    pub(crate) fn finish(&mut self) {
        self.runs.sort_unstable_by_key(|run| run.start);
        self.runs.shrink_to_fit();
        self.offsets.shrink_to_fit();
        self.xs.shrink_to_fit();
    }

    /// The units of the run `start..start + len`, if it has a record: each
    /// unit's byte range inside the run's text and its left edge.
    pub(crate) fn get(
        &self,
        start: u32,
        len: u32,
    ) -> Option<impl Iterator<Item = (usize, usize, f32)> + '_> {
        let run = self.runs[self.find(start, len)?];
        let first = run.first as usize;
        let end = first + usize::from(run.units);
        let offsets = self.offsets.get(first..end)?;
        let xs = self.xs.get(first..end)?;
        let len = len as usize;
        Some((0..offsets.len()).map(move |unit| {
            let from = usize::from(offsets[unit]).min(len);
            let to = offsets
                .get(unit + 1)
                .map_or(len, |&next| usize::from(next).clamp(from, len));
            (from, to, xs[unit])
        }))
    }

    /// The advance of the run `start..start + len` when it has a record
    /// (its extent for culling and bounding opacity groups).
    pub(crate) fn width(&self, start: u32, len: u32) -> Option<f32> {
        self.find(start, len).map(|at| self.runs[at].width)
    }

    fn find(&self, start: u32, len: u32) -> Option<usize> {
        let at = self.runs.partition_point(|run| run.start < start);
        let run = self.runs.get(at)?;
        (run.start == start && u32::from(run.len) == len).then_some(at)
    }

    pub(crate) fn bytes(&self) -> usize {
        self.runs.capacity() * std::mem::size_of::<Run>()
            + self.offsets.capacity() * std::mem::size_of::<u16>()
            + self.xs.capacity() * std::mem::size_of::<f32>()
    }
}

// The sizes of the records layout makes many of (see the README's
// "Memory"): a change here is a change in bytes per box, per line or per
// drawing command.
const _: () = assert!(std::mem::size_of::<crate::tree::LBox>() == 132);
const _: () = assert!(std::mem::size_of::<crate::tree::Item>() == 20);
const _: () = assert!(std::mem::size_of::<crate::layout::Frag>() == 48);
const _: () = assert!(std::mem::size_of::<crate::layout::Line>() == 24);
const _: () = assert!(std::mem::size_of::<Cmd>() == 28);
const _: () = assert!(std::mem::size_of::<crate::paint::HitCmd>() == 24);
const _: () = assert!(std::mem::size_of::<crate::Entry>() == 32);
const _: () = assert!(std::mem::size_of::<Run>() == 16);
const _: () = assert!(std::mem::size_of::<Join>() == 12);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_are_found_by_their_text() {
        let mut words = Words::default();
        let frag = |start: u32, len: u32, x: f32| Frag {
            kind: crate::layout::FragKind::Text,
            flags: 0,
            box_id: 0,
            x,
            y: 0.0,
            w: 10.0,
            h: 0.0,
            baseline: 0.0,
            start,
            len,
            adv: 0,
            justify: 0.0,
            joins: 0,
        };
        // Painted out of text order.
        words.push(0, 5.0);
        words.push(3, 8.5);
        words.end_run(0, &frag(40, 6, 5.0));
        words.push(0, 1.0);
        words.end_run(2, &frag(10, 4, 1.0));
        words.push(2, 3.0);
        words.end_run(2, &frag(20, 4, 1.0));
        words.finish();
        let units: Vec<_> = words.get(40, 6).unwrap().collect();
        assert_eq!(units, vec![(0, 3, 5.0), (3, 6, 8.5)]);
        // One unit at the command's own place: no record.
        assert!(words.get(10, 4).is_none());
        let units: Vec<_> = words.get(20, 4).unwrap().collect();
        assert_eq!(units, vec![(2, 4, 3.0)]);
        assert!(words.get(40, 5).is_none());
        assert_eq!(words.width(40, 6), Some(10.0));
    }
}
