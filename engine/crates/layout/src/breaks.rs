//! Where a line may break between two characters: a reduced form of the
//! pair rules of UAX #14 (Unicode Line Breaking Algorithm), as CSS Text 3
//! section 5 asks for.
//!
//! Classes kept: spaces (SP), zero width space (ZW), glue (GL: no-break
//! spaces, word joiner, non-breaking hyphen), opening and closing
//! punctuation (OP, CL), punctuation that sticks to what precedes it (EX,
//! IS, SY), hyphens and other break-after characters (HY, BA), dashes
//! that break on both sides (B2), ideographs and the other characters of
//! East Asian writing that break on both sides (ID), small kana and
//! similar non-starters (NS), and everything else (AL, which here
//! includes digits).
//!
//! Rules applied, in this order (LB numbers from UAX #14):
//! no break before a space (LB7), break after a space (LB18), break
//! after ZW (LB8), none before ZW (LB7), none around GL (LB12), none
//! before CL, EX, IS, SY or NS (LB13, LB21), none after OP (LB14), break
//! after HY and BA when a letter follows and a letter or digit precedes
//! (LB21, restricted as browsers do so that "-1" and "--x" stay whole),
//! break before and after ID (LB30a/31 for the classes kept), none
//! otherwise.
//!
//! Not done: Thai, Lao and Khmer dictionary breaking, the numeric
//! context rules (LB25), emoji sequences, hyphenation at soft hyphens
//! (a soft hyphen allows a break but no hyphen is drawn).

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Class {
    Sp,
    Zw,
    Gl,
    Op,
    Cl,
    Ex,
    Hy,
    Ba,
    Id,
    Ns,
    Al,
}

pub(crate) fn class(ch: char) -> Class {
    match ch {
        ' '
        | '\u{1680}'
        | '\u{2000}'..='\u{2006}'
        | '\u{2008}'..='\u{200A}'
        | '\u{205F}'
        | '\u{3000}' => Class::Sp,
        '\u{200B}' => Class::Zw,
        '\u{A0}' | '\u{202F}' | '\u{2007}' | '\u{2011}' | '\u{2060}' | '\u{FEFF}' | '\u{200D}' => {
            Class::Gl
        }
        '(' | '[' | '{' | '\u{2018}' | '\u{201C}' | '\u{3008}' | '\u{300A}' | '\u{300C}'
        | '\u{300E}' | '\u{3010}' | '\u{3014}' | '\u{FF08}' | '\u{FF3B}' | '\u{FF5B}'
        | '\u{A1}' | '\u{BF}' => Class::Op,
        ')' | ']' | '}' | '\u{2019}' | '\u{201D}' | '\u{3001}' | '\u{3002}' | '\u{3009}'
        | '\u{300B}' | '\u{300D}' | '\u{300F}' | '\u{3011}' | '\u{3015}' | '\u{FF09}'
        | '\u{FF0C}' | '\u{FF0E}' | '\u{FF3D}' | '\u{FF5D}' => Class::Cl,
        '!' | '?' | ',' | '.' | ':' | ';' | '/' | '\u{FF01}' | '\u{FF1F}' | '\u{FF1A}'
        | '\u{FF1B}' | '%' | '\u{2026}' => Class::Ex,
        '-' => Class::Hy,
        '\u{AD}' | '\u{2010}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '|' => Class::Ba,
        // Small kana, the prolonged sound mark, iteration marks.
        '\u{3041}' | '\u{3043}' | '\u{3045}' | '\u{3047}' | '\u{3049}' | '\u{3063}'
        | '\u{3083}' | '\u{3085}' | '\u{3087}' | '\u{308E}' | '\u{30A1}' | '\u{30A3}'
        | '\u{30A5}' | '\u{30A7}' | '\u{30A9}' | '\u{30C3}' | '\u{30E3}' | '\u{30E5}'
        | '\u{30E7}' | '\u{30EE}' | '\u{30FC}' | '\u{3005}' | '\u{309D}' | '\u{309E}'
        | '\u{30FD}' | '\u{30FE}' | '\u{30FB}' => Class::Ns,
        '\u{2E80}'..='\u{2FFF}'
        | '\u{3040}'..='\u{30FF}'
        | '\u{3100}'..='\u{312F}'
        | '\u{31A0}'..='\u{31FF}'
        | '\u{3400}'..='\u{4DBF}'
        | '\u{4E00}'..='\u{9FFF}'
        | '\u{A000}'..='\u{A4CF}'
        | '\u{F900}'..='\u{FAFF}'
        | '\u{FE30}'..='\u{FE4F}'
        | '\u{FF01}'..='\u{FF60}'
        | '\u{FFE0}'..='\u{FFE6}'
        | '\u{1F300}'..='\u{1FAFF}'
        | '\u{20000}'..='\u{3FFFD}' => Class::Id,
        _ => Class::Al,
    }
}

/// Whether a line may break between `before` and `after`. `earlier` is
/// the character before `before`, if any.
pub(crate) fn may_break(earlier: Option<char>, before: char, after: char) -> bool {
    let (a, b) = (class(before), class(after));
    if b == Class::Sp {
        return false;
    }
    if a == Class::Sp {
        return true;
    }
    if b == Class::Zw {
        return false;
    }
    if a == Class::Zw {
        return true;
    }
    if a == Class::Gl || b == Class::Gl {
        return false;
    }
    if matches!(b, Class::Cl | Class::Ex | Class::Ns) {
        return false;
    }
    if a == Class::Op {
        return false;
    }
    if matches!(a, Class::Hy | Class::Ba) {
        if before == '\u{AD}' || before == '|' {
            return before == '\u{AD}';
        }
        let after_word = earlier.is_some_and(char::is_alphanumeric);
        return after_word && (after.is_alphabetic() || b == Class::Id || b == Class::Op);
    }
    if a == Class::Id || b == Class::Id {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn breaks(text: &str) -> Vec<usize> {
        let chars: Vec<char> = text.chars().collect();
        (1..chars.len())
            .filter(|&index| {
                let earlier = if index >= 2 {
                    Some(chars[index - 2])
                } else {
                    None
                };
                may_break(earlier, chars[index - 1], chars[index])
            })
            .collect()
    }

    #[test]
    fn pair_rules() {
        assert_eq!(breaks("ab cd"), [3]);
        assert_eq!(breaks("ab  cd"), [4]);
        assert_eq!(breaks("ab\u{A0}cd"), []);
        assert_eq!(breaks("well-known"), [5]);
        assert_eq!(breaks("x -1"), [2]);
        assert_eq!(breaks("a-1"), []);
        assert_eq!(breaks("(a) b"), [4]);
        assert_eq!(breaks("a, b."), [3]);
        assert_eq!(breaks("ab\u{200B}cd"), [3]);
        assert_eq!(breaks("\u{6F22}\u{5B57}\u{3002}\u{6F22}"), [1, 3]);
        assert_eq!(breaks("a\u{6F22}b"), [1, 2]);
        assert_eq!(breaks("abc/def"), []);
    }
}
