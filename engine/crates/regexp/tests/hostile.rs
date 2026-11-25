//! Adversarial / never-crash tests for `feather-regexp`.
//!
//! Verifies that catastrophic backtracking, huge repetition counts, 10,000+
//! levels of nesting, long inputs, tiny budgets, and arbitrary UTF-16 byte
//! sequences never panic and never overflow the native call stack.

use feather_regexp::{Flags, OutOfBudget, compile, compile_str};

fn u16s(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

#[test]
fn catastrophic_backtracking_respects_budget() {
    for pat in [
        "(a*)*b",
        "(a+)+b",
        "(a|aa)+b",
        "([a-zA-Z]+)*$",
        "(a?){30}a{30}b",
        "((a*)*)*b",
    ] {
        let re = compile_str(pat, Flags::EMPTY).expect("should compile");
        let input = u16s(&format!("{}!", "a".repeat(30)));
        let mut budget = 50_000;
        let res = re.match_at(&input, 0, &mut budget);
        assert_eq!(
            res,
            Err(OutOfBudget),
            "pattern /{pat}/ should terminate with OutOfBudget"
        );
        assert_eq!(budget, 0);
    }
}

#[test]
fn huge_quantifiers_never_hang_or_oom() {
    // `(?:){1e9}` is literal `{1e9}` in Annex B and SyntaxError in `u` mode.
    let r_annex = compile_str("(?:){1e9}", Flags::EMPTY).unwrap();
    let mut b = 10_000;
    assert!(r_annex.match_at(&u16s("{1e9}"), 0, &mut b).unwrap().is_some());
    assert!(compile_str("(?:){1e9}", Flags::parse("u").unwrap()).is_err());

    // `(?:){1000000000}`: empty body folds away cleanly and matches in O(1).
    let r_empty = compile_str("(?:){1000000000}", Flags::EMPTY).unwrap();
    let mut b = 10_000;
    assert!(r_empty.match_at(&[], 0, &mut b).unwrap().is_some());

    // `((?:)){1000000000}` and `(?:a?){1000000000}` execute bounded by budget.
    for pat in ["((?:)){1000000000}", "(?:a?){1000000000}", "(?:a|){1000000000}"] {
        let re = compile_str(pat, Flags::EMPTY).unwrap();
        let mut budget = 20_000;
        assert_eq!(re.match_at(&u16s("a"), 0, &mut budget), Err(OutOfBudget));
    }

    // `(a){1000000000}` fails cleanly on short input without looping a billion times.
    let r_a = compile_str("(a){1000000000}", Flags::EMPTY).unwrap();
    let mut b = 10_000;
    assert!(r_a.match_at(&u16s("aaaa"), 0, &mut b).unwrap().is_none());

    // Overflowing decimal quantifier bounds (more than u64::MAX).
    let r_huge = compile_str("a{999999999999999999999999999999}", Flags::EMPTY).unwrap();
    let mut b = 10_000;
    assert!(r_huge.match_at(&u16s("aaa"), 0, &mut b).unwrap().is_none());
    // Out-of-order even beyond u64::MAX must still be rejected.
    assert!(
        compile_str(
            "a{999999999999999999999999999999,999999999999999999999999999998}",
            Flags::EMPTY
        )
        .is_err()
    );
}

#[test]
fn deep_nesting_10000_groups_no_stack_overflow() {
    const DEPTH: usize = 10_000;

    // 10,000 nested capturing groups
    let pat = format!("{}a{}", "(".repeat(DEPTH), ")".repeat(DEPTH));
    let re = compile_str(&pat, Flags::parse("u").unwrap()).unwrap();
    assert_eq!(re.group_count(), DEPTH);
    let mut budget = 1_000_000;
    let caps = re.match_at(&u16s("a"), 0, &mut budget).unwrap().unwrap();
    assert_eq!(caps.full_match(), (0, 1));
    assert_eq!(caps.get(DEPTH), Some((0, 1)));

    // 10,000 nested non-capturing groups
    let nc = format!("{}a{}", "(?:".repeat(DEPTH), ")".repeat(DEPTH));
    let re_nc = compile_str(&nc, Flags::EMPTY).unwrap();
    let mut budget = 1_000_000;
    assert!(re_nc.match_at(&u16s("a"), 0, &mut budget).unwrap().is_some());

    // 10,000 nested named capturing groups (O(N) memory, not O(N^2))
    let mut named = String::with_capacity(DEPTH * 10);
    for i in 0..DEPTH {
        named.push_str(&format!("(?<g{i}>"));
    }
    named.push('a');
    for _ in 0..DEPTH {
        named.push(')');
    }
    let re_named = compile_str(&named, Flags::parse("u").unwrap()).unwrap();
    assert_eq!(re_named.group_count(), DEPTH);
    assert_eq!(re_named.group_names().len(), DEPTH);
    let mut budget = 1_000_000;
    assert!(re_named.match_at(&u16s("a"), 0, &mut budget).unwrap().is_some());

    // 10,000 nested v-mode character classes
    let vcls = format!("{}a{}", "[".repeat(DEPTH), "]".repeat(DEPTH));
    let re_v = compile_str(&vcls, Flags::parse("v").unwrap()).unwrap();
    let mut budget = 100_000;
    assert!(re_v.match_at(&u16s("a"), 0, &mut budget).unwrap().is_some());

    // 10,000 nested lookaheads and lookbehinds
    let la = format!("{}a{}", "(?=".repeat(DEPTH), ")".repeat(DEPTH));
    let re_la = compile_str(&la, Flags::EMPTY).unwrap();
    let mut budget = 1_000_000;
    assert!(re_la.match_at(&u16s("a"), 0, &mut budget).unwrap().is_some());

    let lb = format!("{}a{}", "(?<=".repeat(DEPTH), ")".repeat(DEPTH));
    let re_lb = compile_str(&lb, Flags::EMPTY).unwrap();
    let mut budget = 1_000_000;
    assert!(re_lb.match_at(&u16s("a"), 1, &mut budget).unwrap().is_some());

    // 10,000 alternatives
    let alts = format!("{}b", "a|".repeat(DEPTH));
    let re_alts = compile_str(&alts, Flags::EMPTY).unwrap();
    let mut budget = 1_000_000;
    assert!(re_alts.match_at(&u16s("b"), 0, &mut budget).unwrap().is_some());

    // Unterminated 10,000 groups returns SyntaxError cleanly
    assert!(compile_str(&"(".repeat(DEPTH), Flags::EMPTY).is_err());
}

#[test]
fn long_inputs_and_tiny_budgets_never_panic() {
    let long = u16s(&format!("{}needle", "x".repeat(100_000)));
    let re = compile_str("needle", Flags::EMPTY).unwrap();
    let mut budget = 5_000_000;
    let m = re.exec_from(&long, 0, &mut budget).unwrap().unwrap();
    assert_eq!(m.full_match(), (100_000, 100_006));

    // Tiny budget stops cleanly
    let mut tiny = 1_000;
    assert_eq!(re.exec_from(&long, 0, &mut tiny), Err(OutOfBudget));

    // Step through budgets 0..=15 on a backtracking pattern
    let bt = compile_str("(a|ab)*(?<=b)(?:\\p{RGI_Emoji}|c)", Flags::parse("v").unwrap()).unwrap();
    let inp = u16s("ababc");
    for limit in 0..=15 {
        let mut b = limit;
        let _ = bt.match_at(&inp, 0, &mut b);
    }
}

#[test]
fn arbitrary_hostile_utf16_fuzz_never_panics() {
    let mut seed: u64 = 0xDEAD_BEEF_CAFE_BABE;
    let mut next = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        seed
    };

    let alphabet: &[u16] = &[
        b'(' as u16, b')' as u16, b'[' as u16, b']' as u16, b'{' as u16, b'}' as u16,
        b'\\' as u16, b'?' as u16, b'*' as u16, b'+' as u16, b'|' as u16, b'^' as u16,
        b'$' as u16, b'.' as u16, b'-' as u16, b'&' as u16, b':' as u16, b'<' as u16,
        b'>' as u16, b'=' as u16, b'!' as u16, b',' as u16, b'0' as u16, b'1' as u16,
        b'9' as u16, b'a' as u16, b'c' as u16, b'i' as u16, b'k' as u16, b'm' as u16,
        b'p' as u16, b'q' as u16, b's' as u16, b'u' as u16, b'x' as u16, b'w' as u16,
        0x0000, 0x000A, 0xD800, 0xD83D, 0xDC00, 0xDE00, 0xFFFF,
    ];
    let flag_sets = ["", "i", "m", "s", "u", "iu", "v", "iv", "ims", "gmy"];
    let input = [b'a' as u16, 0xD83D, 0xDE00, 0xD83D, b'\n' as u16, b'1' as u16];

    for _ in 0..5_000 {
        let len = (next() % 32) as usize;
        let mut pat = Vec::with_capacity(len);
        for _ in 0..len {
            pat.push(alphabet[(next() as usize) % alphabet.len()]);
        }
        let f = Flags::parse(flag_sets[(next() as usize) % flag_sets.len()]).unwrap();
        if let Ok(re) = compile(&pat, f) {
            let mut budget = 2_000;
            let _ = re.exec_from(&input, 0, &mut budget);
        }
    }
}
