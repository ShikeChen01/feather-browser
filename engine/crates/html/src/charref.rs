//! Named character reference lookup (13.2.5.78).

use crate::entities::{ENTITIES, Entity, MAX_NAME_LEN, NAMES};

fn name(entity: &Entity) -> &'static [u8] {
    let start = entity.off as usize;
    &NAMES.as_bytes()[start..start + entity.len as usize]
}

/// A matched named character reference.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Match {
    /// Bytes of input the name takes, without the `&`.
    pub len: usize,
    pub first: char,
    pub second: Option<char>,
}

/// Finds the longest name in the table that `input` starts with. `input` is
/// what follows the `&`.
pub(crate) fn longest_match(input: &[u8]) -> Option<Match> {
    let mut lo = 0;
    let mut hi = ENTITIES.len();
    let mut best = None;
    // Invariant: every entry in lo..hi starts with input[..i].
    for (i, &byte) in input.iter().enumerate().take(MAX_NAME_LEN) {
        let range = &ENTITIES[lo..hi];
        // Within the range, entries are ordered by their byte at `i`, with
        // names that end before `i` first.
        let start = range.partition_point(|e| name(e).get(i).is_none_or(|&b| b < byte));
        let end = range.partition_point(|e| name(e).get(i).is_none_or(|&b| b <= byte));
        hi = lo + end;
        lo += start;
        if lo == hi {
            break;
        }
        if ENTITIES[lo].len as usize == i + 1 {
            best = Some(lo);
        }
    }
    let entity = &ENTITIES[best?];
    Some(Match {
        len: entity.len as usize,
        first: char::from_u32(entity.first)?,
        second: char::from_u32(entity.second as u32).filter(|_| entity.second != 0),
    })
}

/// The characters `&name;` stands for: `name` is the reference without its
/// `&` and without its `;`. Only the names the standard lists with a
/// semicolon are found; the legacy spellings without one are a concession
/// of the HTML tokenizer and not names of their own.
pub(crate) fn exact(name: &str) -> Option<(char, Option<char>)> {
    let mut key = [0u8; MAX_NAME_LEN];
    let len = name.len() + 1;
    let slot = key.get_mut(..len)?;
    slot[..len - 1].copy_from_slice(name.as_bytes());
    slot[len - 1] = b';';
    let key = &key[..len];
    let index = ENTITIES
        .binary_search_by(|entity| self::name(entity).cmp(key))
        .ok()?;
    let entity = &ENTITIES[index];
    Some((
        char::from_u32(entity.first)?,
        char::from_u32(entity.second as u32).filter(|_| entity.second != 0),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_names() {
        assert_eq!(exact("amp"), Some(('&', None)));
        assert_eq!(exact("nbsp"), Some(('\u{a0}', None)));
        assert_eq!(exact("NotEqualTilde"), Some(('\u{2242}', Some('\u{338}'))));
        assert_eq!(
            exact("CounterClockwiseContourIntegral"),
            Some(('\u{2233}', None))
        );
        // No prefix matching, no names given with their semicolon, nothing
        // longer than the longest name.
        assert_eq!(exact("am"), None);
        assert_eq!(exact("amp;"), None);
        assert_eq!(exact("ampx"), None);
        assert_eq!(exact(""), None);
        assert_eq!(exact("é"), None);
        assert_eq!(exact(&"a".repeat(MAX_NAME_LEN)), None);
        assert_eq!(exact(&"a".repeat(1000)), None);
        let with_semicolon = ENTITIES
            .iter()
            .filter(|e| name(e).ends_with(b";"))
            .inspect(|e| {
                let n = name(e);
                let n = std::str::from_utf8(&n[..n.len() - 1]).unwrap();
                assert_eq!(exact(n).map(|m| m.0 as u32), Some(e.first), "{n}");
            })
            .count();
        assert_eq!(with_semicolon, 2125);
    }

    #[test]
    fn table_is_sorted() {
        assert_eq!(ENTITIES.len(), 2231);
        for pair in ENTITIES.windows(2) {
            assert!(name(&pair[0]) < name(&pair[1]));
        }
        assert_eq!(
            ENTITIES.iter().map(|e| e.len as usize).max(),
            Some(MAX_NAME_LEN)
        );
    }

    #[test]
    fn every_name_matches_itself() {
        for entity in &ENTITIES {
            let m = longest_match(name(entity)).unwrap();
            assert_eq!(m.len, entity.len as usize);
            assert_eq!(m.first as u32, entity.first);
            assert_eq!(m.second.map_or(0, |c| c as u32), entity.second as u32);
        }
    }

    #[test]
    fn longest_prefix_wins() {
        let m = longest_match(b"notin;x").unwrap();
        assert_eq!((m.len, m.first), (6, '\u{2209}'));
        let m = longest_match(b"notit;").unwrap();
        assert_eq!((m.len, m.first), (3, '\u{ac}'));
        let m = longest_match(b"amp").unwrap();
        assert_eq!((m.len, m.first, m.second), (3, '&', None));
        let m = longest_match(b"NotEqualTilde;").unwrap();
        assert_eq!((m.first, m.second), ('\u{2242}', Some('\u{338}')));
        assert_eq!(longest_match(b"zzz;"), None);
        assert_eq!(longest_match(b""), None);
        assert_eq!(longest_match(b"am"), None);
        assert_eq!(longest_match("é".as_bytes()), None);
    }
}
