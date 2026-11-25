//! Specification and public-API tests for `feather-regexp`.

use feather_regexp::{Flags, OutOfBudget, UNICODE_VERSION, compile, compile_str};

fn u16s(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn match0(pat: &str, flags: &str, input: &str) -> Option<Vec<Option<(usize, usize)>>> {
    let f = Flags::parse(flags).expect("valid flags");
    let re = compile_str(pat, f).expect("valid pattern");
    let inp = u16s(input);
    let mut budget = 1_000_000;
    re.match_at(&inp, 0, &mut budget)
        .expect("within budget")
        .map(|c| c.spans().to_vec())
}

#[test]
fn flags_parsing_and_display() {
    assert_eq!(UNICODE_VERSION, "17.0.0");
    let f = Flags::parse("ygim").unwrap();
    assert!(f.global && f.ignore_case && f.multiline && f.sticky);
    assert!(!f.unicode && !f.unicode_sets && !f.dot_all && !f.has_indices);
    assert_eq!(f.to_string(), "gimy");

    assert!(Flags::parse("uv").is_err());
    assert!(Flags::parse("gg").is_err());
    assert!(Flags::parse("z").is_err());
    assert!(Flags::parse_utf16(&u16s("dsu")).is_ok());
    assert!(Flags::parse_utf16(&u16s("uv")).is_err());

    let mut both = Flags::EMPTY;
    both.unicode = true;
    both.unicode_sets = true;
    assert!(compile(&u16s("a"), both).is_err());
}

#[test]
fn group_count_and_duplicate_names() {
    let re = compile_str("(?<a>x)|(?<b>(?<a>y)(z))", Flags::parse("u").unwrap()).unwrap();
    assert_eq!(re.group_count(), 4);
    assert_eq!(
        re.group_names(),
        &[
            ("a".to_string(), vec![1, 3]),
            ("b".to_string(), vec![2]),
        ]
    );
    let mut budget = 100_000;
    let caps1 = re.match_at(&u16s("x"), 0, &mut budget).unwrap().unwrap();
    assert_eq!(re.named_capture(&caps1, "a"), Some((0, 1)));
    assert_eq!(re.named_capture(&caps1, "b"), None);

    let caps2 = re.match_at(&u16s("yz"), 0, &mut budget).unwrap().unwrap();
    assert_eq!(re.named_capture(&caps2, "a"), Some((0, 1)));
    assert_eq!(re.named_capture(&caps2, "b"), Some((0, 2)));
    assert_eq!(caps2.get(4), Some((1, 2)));
}

#[test]
fn repeat_matcher_empty_check_and_capture_reset() {
    assert_eq!(match0("(a*)*", "", ""), Some(vec![Some((0, 0)), None]));
    assert_eq!(
        match0("(a*)+", "", ""),
        Some(vec![Some((0, 0)), Some((0, 0))])
    );
    assert_eq!(match0("(a*)?", "", ""), Some(vec![Some((0, 0)), None]));
    assert_eq!(
        match0("(a*){1,2}", "", ""),
        Some(vec![Some((0, 0)), Some((0, 0))])
    );
    assert_eq!(match0("(a){0}", "", "a"), Some(vec![Some((0, 0)), None]));
    assert_eq!(
        match0("(?:(a)|(b))+$", "", "ab"),
        Some(vec![Some((0, 2)), None, Some((1, 2))])
    );
    assert_eq!(
        match0("(a|b?)*", "", "a"),
        Some(vec![Some((0, 1)), Some((0, 1))])
    );
    assert_eq!(
        match0("(?=(a))*", "", "a"),
        Some(vec![Some((0, 0)), None])
    );
    assert_eq!(
        match0("(?=(a)){2}", "", "a"),
        Some(vec![Some((0, 0)), Some((0, 1))])
    );
}

#[test]
fn backreferences_lookbehind_and_modifiers() {
    // Lookbehind matches right-to-left: \1 runs before (a) in (?<=(a)\1)
    let re = compile_str("(?<=(a)\\1)$", Flags::EMPTY).unwrap();
    let mut b = 100_000;
    let c = re.exec_from(&u16s("aa"), 0, &mut b).unwrap().unwrap();
    assert_eq!(c.full_match(), (2, 2));
    assert_eq!(c.get(1), Some((1, 2)));

    // \1(a) in lookbehind captures (a) first, then matches \1 to its left
    let re2 = compile_str("(?<=\\1(a))$", Flags::EMPTY).unwrap();
    let c2 = re2.exec_from(&u16s("aa"), 0, &mut b).unwrap().unwrap();
    assert_eq!(c2.full_match(), (2, 2));
    assert_eq!(c2.get(1), Some((1, 2)));
    assert!(re2.exec_from(&u16s("ba"), 0, &mut b).unwrap().is_none());

    // Local modifiers affect backreferences, dot, ^/$ and \b
    assert!(match0("(a)(?i:\\1)", "", "aA").is_some());
    assert!(match0("(a)(?-i:\\1)", "i", "aA").is_none());
    assert!(match0("(?i:(a))\\1", "", "aA").is_none());
    assert!(match0("(?s:.)", "", "\n").is_some());
    assert!(match0("(?-s:.)", "s", "\n").is_none());
}

#[test]
fn unicode_case_folding_and_v_mode_sets() {
    // Kelvin sign U+212A and Long S U+017F in \w / \b under iu vs i
    assert!(match0("\\w", "iu", "\u{212A}").is_some());
    assert!(match0("\\w", "iu", "\u{017F}").is_some());
    assert!(match0("\\w", "i", "\u{212A}").is_none());
    assert!(match0("\\w", "i", "\u{017F}").is_none());
    assert!(match0("\\W", "iu", "\u{212A}").is_none());

    // \P{Lowercase} differs between iu and iv per ECMA-262 22.2.2.9
    assert!(match0("\\P{Lowercase}", "iu", "a").is_some());
    assert!(match0("\\P{Lowercase}", "iv", "a").is_none());
    assert!(match0("[^\\P{Lowercase}]", "iu", "a").is_none());
    assert!(match0("[^\\P{Lowercase}]", "iv", "a").is_some());

    // v-mode \q{...} longest-first matching, backtracking, and iv case folding
    assert_eq!(
        match0("[\\q{a|ab}]", "v", "ab"),
        Some(vec![Some((0, 2))])
    );
    assert_eq!(
        match0("[\\q{a|ab}]b", "v", "ab"),
        Some(vec![Some((0, 2))])
    );
    // ECMA-262 spec: /[\q{B}]/iv must match both "B" and "b"
    assert_eq!(match0("[\\q{B}]", "iv", "B"), Some(vec![Some((0, 1))]));
    assert_eq!(match0("[\\q{B}]", "iv", "b"), Some(vec![Some((0, 1))]));
    assert_eq!(match0("[\\q{b}]", "iv", "B"), Some(vec![Some((0, 1))]));

    // Properties of strings (RGI_Emoji / ZWJ sequence)
    let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
    assert_eq!(
        match0("\\p{RGI_Emoji_ZWJ_Sequence}", "v", family),
        Some(vec![Some((0, family.encode_utf16().count()))])
    );
    assert_eq!(
        match0("\\p{RGI_Emoji}", "v", family),
        Some(vec![Some((0, family.encode_utf16().count()))])
    );
}

#[test]
fn utf16_surrogate_pair_and_lone_surrogates() {
    // Surrogate pair snap-back at mid-pair index in Unicode mode
    let re = compile_str(".", Flags::parse("yu").unwrap()).unwrap();
    let emoji = u16s("\u{1F600}"); // [0xD83D, 0xDE00]
    let mut b = 10_000;
    let c = re.match_at(&emoji, 1, &mut b).unwrap().unwrap();
    assert_eq!(c.full_match(), (0, 2));

    // Lone high surrogate backreference in `u` mode must not match half of a pair
    let pat = [b'(' as u16, 0xD83D, b')' as u16, b'\\' as u16, b'1' as u16];
    let re_lone = compile(&pat, Flags::parse("u").unwrap()).unwrap();
    let input_pair = [0xD83D, 0xD83D, 0xDE00];
    assert!(re_lone.match_at(&input_pair, 0, &mut b).unwrap().is_none());
    let input_two_lones = [0xD83D, 0xD83D];
    assert_eq!(
        re_lone
            .match_at(&input_two_lones, 0, &mut b)
            .unwrap()
            .unwrap()
            .full_match(),
        (0, 2)
    );

    // Out-of-bounds index never panics
    assert!(re.match_at(&emoji, 99, &mut b).unwrap().is_none());
    assert!(re.exec_from(&emoji, 99, &mut b).unwrap().is_none());

    // Zero budget immediately reports OutOfBudget
    let mut zero = 0;
    assert_eq!(re.match_at(&emoji, 0, &mut zero), Err(OutOfBudget));
}
