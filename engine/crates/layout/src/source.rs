//! Text drawn from the document instead of a copy of it.
//!
//! While the box tree is built, white space is collapsed and
//! `text-transform` applied into one string, `Tree::text`, which the line
//! breaker, the display list (`Cmd::Text`, `Cmd::Upright`) and the page's
//! box records address by byte offset. A [`Page`](crate::Page) laid out
//! with `Input::keep_text` keeps that string. Without it, the page keeps a
//! [`Store`] instead: where the bytes it reads of the string are in the
//! document, as spans of a text node's own data (`(node, byte)` at a
//! constant distance from the string's offsets), and a small owned copy
//! of the rest (`text-transform`, generated content, list markers, form
//! controls, bidi-reordered lines, and pieces of a text node too short to
//! be worth a span of 12 bytes: table cells, words between elements).
//!
//! When the page is made, each text box's part of the string is matched
//! against its text node's data ([`align`]): equal bytes go together, and
//! white space in the data that is not in the string was collapsed away.
//! A collapsible white-space character (tab, line feed, carriage return,
//! form feed) that became one space is matched to that space: a span goes
//! on over it, and the text read has a space there again (the only bytes
//! under a span that can differ from the string's are those four, as none
//! of them is ever in the string). Where the bytes stop matching
//! (`text-transform`), the rest of the box is copied.
//!
//! The page records the document's mutation epoch, and a hash of the
//! document's bytes under its spans (4 bytes). Given a document changed
//! since layout, it draws the document's text only if those bytes are
//! still what they were (an attribute changed, or a node it does not draw
//! from), and none of it otherwise; the copies are drawn as laid out.

use feather_dom::{Document, NodeId};

/// Where a run of bytes of `Tree::text` came from: from `at` on (to the
/// next span), the bytes at the same distance from `src` in the data of
/// text node `node`; or, with `node` 0, from `src` on in the store's own
/// text (in a [`Store`]) or nowhere in the document (from [`align`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Span {
    pub at: u32,
    pub node: u32,
    pub src: u32,
}

/// Where bytes `start..end` of `text` (one text box's) are in the data of
/// text node `node`, as spans that end with one from nowhere at the byte
/// where they stop matching (`end` when they all do).
pub(crate) fn align(text: &str, start: u32, end: u32, node: u32, document: &Document) -> Vec<Span> {
    let mut spans = Vec::new();
    let (Some(string), Some(data)) = (
        text.get(start as usize..end as usize),
        NodeId::from_raw(node).and_then(|id| document.text(id)),
    ) else {
        return spans;
    };
    let (ours, theirs) = (string.as_bytes(), data.as_bytes());
    let (mut i, mut j) = (0usize, 0usize);
    let mut distance: Option<usize> = None;
    while i < ours.len() && j < theirs.len() {
        if ours[i] == theirs[j] || (ours[i] == b' ' && loose(theirs[j])) {
            if distance != Some(j - i) {
                // Matching goes on from character boundaries only: the
                // data is skipped where it is ASCII white space.
                distance = Some(j - i);
                let (Ok(at), Ok(src)) = (u32::try_from(i), u32::try_from(j)) else {
                    break;
                };
                spans.push(Span {
                    at: start + at,
                    node,
                    src,
                });
            }
            i += 1;
            j += 1;
        } else if theirs[j].is_ascii_whitespace() {
            j += 1;
        } else {
            break;
        }
    }
    // A character matched in part is not the document's.
    while i > 0 && !string.is_char_boundary(i) {
        i -= 1;
    }
    let stop = start + i as u32;
    spans.retain(|span| span.at < stop);
    spans.push(Span {
        at: stop,
        node: 0,
        src: 0,
    });
    spans
}

/// What a page that does not keep its text keeps instead.
#[derive(Default)]
pub(crate) struct Store {
    /// Sorted by `at`; `node` 0: from `owned`.
    spans: Vec<Span>,
    owned: String,
    /// The length of the page's text: where the last span ends.
    len: u32,
    /// A hash of the document's bytes under the spans when laid out.
    hash: u32,
}

/// Pieces of a text node shorter than this are copied (a span is 12 bytes,
/// and one after the piece may be needed to go on with a copy).
const MIN_SPAN: u32 = 16;

/// FNV-1a, going on from `h`.
fn hash(mut h: u32, bytes: &[u8]) -> u32 {
    for &byte in bytes {
        h ^= u32::from(byte);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// Collapsible white space of the document drawn as the space it became.
fn loose(byte: u8) -> bool {
    matches!(byte, b'\t' | b'\n' | b'\r' | b'\x0c')
}

impl Store {
    /// The store for the bytes of `text` in `needed` (byte ranges, any
    /// order), from `map`: spans in the order of their `at` (bytes before
    /// the first come from nowhere).
    pub(crate) fn new(
        text: &str,
        map: impl Iterator<Item = Span>,
        mut needed: Vec<(u32, u32)>,
        document: &Document,
    ) -> Store {
        needed.retain(|&(from, to)| to > from);
        needed.sort_unstable();
        // Merged into ranges that do not touch.
        let mut merged: Vec<(u32, u32)> = Vec::with_capacity(needed.len().min(1 << 16));
        for (from, to) in needed {
            match merged.last_mut() {
                Some(last) if from <= last.1 => last.1 = last.1.max(to),
                _ => merged.push((from, to)),
            }
        }
        let text_len = u32::try_from(text.len()).unwrap_or(u32::MAX);
        let mut store = Store::default();
        let mut next_range = 0usize;
        // The bytes before the map's first span come from nowhere. A span
        // out of order is taken as from nowhere where it would start.
        let mut last_at = 0u32;
        let spans = std::iter::once(Span {
            at: 0,
            node: 0,
            src: 0,
        })
        .chain(map)
        .map(|span| {
            if span.at < last_at {
                Span {
                    at: last_at,
                    node: 0,
                    src: 0,
                }
            } else {
                last_at = span.at;
                span
            }
        });
        let mut spans = spans.peekable();
        while let Some(span) = spans.next() {
            let end = spans.peek().map_or(text_len, |next| next.at).min(text_len);
            if span.at >= end {
                continue;
            }
            // The needed ranges that touch [span.at, end).
            while merged.get(next_range).is_some_and(|&(_, to)| to <= span.at) {
                next_range += 1;
            }
            let mut index = next_range;
            while let Some(&(from, to)) = merged.get(index) {
                if from >= end {
                    break;
                }
                let from = from.max(span.at);
                let to = to.min(end);
                // A short piece of the document's text costs less as a
                // copy (which goes on from a copy before it) than as a
                // span of its own: table cells, words between elements.
                if span.node == 0 || to - from < MIN_SPAN {
                    let Some(bytes) = text.get(from as usize..to as usize) else {
                        index += 1;
                        continue;
                    };
                    let src = u32::try_from(store.owned.len()).unwrap_or(u32::MAX);
                    store.owned.push_str(bytes);
                    store.push(Span {
                        at: from,
                        node: 0,
                        src,
                    });
                } else {
                    store.push(Span {
                        at: from,
                        node: span.node,
                        src: span.src.wrapping_add(from - span.at),
                    });
                }
                if to < end {
                    index += 1;
                } else {
                    break;
                }
            }
            next_range = index;
        }
        store.len = text_len;
        store.hash = store.fingerprint(document);
        store.spans.shrink_to_fit();
        store.owned.shrink_to_fit();
        store
    }

    /// Appends a span, unless it goes on from the last one.
    fn push(&mut self, span: Span) {
        if let Some(last) = self.spans.last()
            && last.node == span.node
            && span.at.wrapping_sub(last.at) == span.src.wrapping_sub(last.src)
        {
            return;
        }
        self.spans.push(span);
    }

    pub(crate) fn bytes(&self) -> usize {
        self.spans.capacity() * std::mem::size_of::<Span>() + self.owned.capacity()
    }

    /// A hash of the bytes of the document under the spans (clipped to
    /// the data of their text nodes), and of the nodes' numbers.
    fn fingerprint(&self, document: &Document) -> u32 {
        let mut h: u32 = 0x811c_9dc5;
        for (index, span) in self.spans.iter().enumerate() {
            if span.node == 0 {
                continue;
            }
            let end = self.spans.get(index + 1).map_or(self.len, |next| next.at);
            let data = NodeId::from_raw(span.node)
                .and_then(|id| document.text(id))
                .map_or(&[][..], str::as_bytes);
            let from = (span.src as usize).min(data.len());
            let to = (span.src as usize)
                .saturating_add(end.saturating_sub(span.at) as usize)
                .min(data.len());
            h = hash(h, &span.node.to_le_bytes());
            h = hash(h, &((to - from) as u32).to_le_bytes());
            h = hash(h, &data[from..to]);
        }
        h
    }

    /// Whether the document's text may be read from `document`: it is
    /// unchanged since layout (`current`), or the bytes the page reads
    /// are still what they were (only attributes or other nodes changed).
    pub(crate) fn readable(&self, document: &Document, current: bool) -> bool {
        current || self.fingerprint(document) == self.hash
    }

    /// The text of bytes `from..to` of the page's text, from `document`:
    /// borrowed when it is one piece of the document's (or the store's
    /// own) text as it was, otherwise put together in `scratch`. `None`
    /// when any of it cannot be had (a text node that changed).
    pub(crate) fn get<'s>(
        &'s self,
        document: &'s Document,
        readable: bool,
        from: u32,
        to: u32,
        scratch: &'s mut String,
    ) -> Option<&'s str> {
        if to <= from {
            return Some("");
        }
        let first = self
            .spans
            .partition_point(|span| span.at <= from)
            .checked_sub(1)?;
        let end_of = |index: usize| self.spans.get(index + 1).map_or(u32::MAX, |next| next.at);
        if to <= end_of(first) {
            let piece = self.piece(document, readable, first, from, to)?;
            if !piece.bytes().any(loose) {
                return Some(piece);
            }
        }
        scratch.clear();
        let mut at = from;
        let mut index = first;
        while at < to {
            let end = end_of(index).min(to);
            let piece = self.piece(document, readable, index, at, end)?;
            scratch.extend(piece.chars().map(|ch| match ch {
                '\t' | '\n' | '\r' | '\x0c' => ' ',
                ch => ch,
            }));
            at = end;
            index += 1;
        }
        Some(scratch.as_str())
    }

    /// Bytes `from..to` of span `index`, which holds them.
    fn piece<'s>(
        &'s self,
        document: &'s Document,
        readable: bool,
        index: usize,
        from: u32,
        to: u32,
    ) -> Option<&'s str> {
        let span = self.spans.get(index)?;
        let start = span.src.checked_add(from.checked_sub(span.at)?)? as usize;
        let end = start.checked_add((to - from) as usize)?;
        if span.node == 0 {
            return self.owned.get(start..end);
        }
        if !readable {
            return None;
        }
        document.text(NodeId::from_raw(span.node)?)?.get(start..end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapsed_text_is_read_from_the_document() {
        let mut doc = Document::new();
        let root = doc.root();
        let a = doc.create_text("the first words of the text\n  and then the words that follow");
        let b = doc.create_text("tiny");
        doc.append_child(root, a);
        doc.append_child(root, b);
        // White space collapsed, "QUX" from nowhere, then the short node.
        let text = "the first words of the text and then the words that followQUXtiny";
        let mut map = align(text, 0, 58, a.get(), &doc);
        assert_eq!(
            map,
            vec![
                Span {
                    at: 0,
                    node: a.get(),
                    src: 0
                }, // the first words and the line feed
                Span {
                    at: 28,
                    node: a.get(),
                    src: 30
                },
                Span {
                    at: 58,
                    node: 0,
                    src: 0
                },
            ]
        );
        map.extend(align(text, 61, 65, b.get(), &doc));
        let store = Store::new(text, map.into_iter(), vec![(0, 40), (30, 65)], &doc);
        let mut scratch = String::new();
        for (from, to) in [
            (0, 27),
            (0, 28),
            (20, 40),
            (28, 58),
            (50, 65),
            (58, 65),
            (3, 3),
        ] {
            assert_eq!(
                store.get(&doc, true, from, to, &mut scratch),
                Some(&text[from as usize..to as usize]),
                "{from}..{to}"
            );
        }
        // Only the line feed's space needed putting together.
        let borrowed = store.get(&doc, true, 0, 27, &mut scratch).map(str::as_ptr);
        assert!(borrowed.is_some() && borrowed != Some(scratch.as_ptr()));
        // The short node is copied, after the text from nowhere.
        assert_eq!(store.owned, "QUXtiny");
        // Another node changes: the text read is still what it was.
        doc.set_text(b, "changed");
        assert!(store.readable(&doc, false));
        assert_eq!(store.get(&doc, true, 58, 65, &mut scratch), Some("QUXtiny"));
        // The text read changes: it is not drawn any more.
        doc.set_text(a, "something else");
        assert!(store.readable(&doc, true));
        assert!(!store.readable(&doc, false));
        assert_eq!(store.get(&doc, false, 0, 27, &mut scratch), None);
        assert_eq!(
            store.get(&doc, false, 58, 65, &mut scratch),
            Some("QUXtiny")
        );
    }

    #[test]
    fn matching_stops_where_the_text_was_transformed() {
        let mut doc = Document::new();
        let root = doc.root();
        let a = doc.create_text("  caf\u{e9} cr\u{e8}me");
        doc.append_child(root, a);
        // Leading white space collapsed away, the rest upper-cased from
        // the second word on.
        let text = "caf\u{e9} CR\u{c8}ME";
        let map = align(text, 0, text.len() as u32, a.get(), &doc);
        assert_eq!(
            map,
            vec![
                Span {
                    at: 0,
                    node: a.get(),
                    src: 2
                },
                Span {
                    at: 6,
                    node: 0,
                    src: 0
                }
            ]
        );
        // "\u{e8}" and "\u{c8}" share their first byte: no half character.
        let text = "caf\u{e9} cr\u{c8}me";
        let map = align(text, 0, text.len() as u32, a.get(), &doc);
        assert_eq!(
            map.last(),
            Some(&Span {
                at: 8,
                node: 0,
                src: 0
            })
        );
        // Out of order spans are taken as from nowhere.
        let store = Store::new(
            "abcdef",
            [
                Span {
                    at: 3,
                    node: 0,
                    src: 0,
                },
                Span {
                    at: 1,
                    node: a.get(),
                    src: 0,
                },
            ]
            .into_iter(),
            vec![(0, 6)],
            &doc,
        );
        let mut scratch = String::new();
        assert_eq!(store.get(&doc, true, 0, 6, &mut scratch), Some("abcdef"));
    }
}
