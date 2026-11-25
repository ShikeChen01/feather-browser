//! The parser must return, with a tree or an error, for every input: no
//! panic, no stack overflow, no runaway loop.

// Only the file reading is used here.
#[allow(dead_code)]
#[path = "../harness/suite.rs"]
mod suite;

use feather_js::{DumpOptions, MAX_NESTING_DEPTH, parse_module, parse_script};

/// Small deterministic generator (xorshift), so failures reproduce.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// Parses as both goals and walks the tree with the printer.
fn exercise(source: &str) {
    for program in [parse_script(source), parse_module(source)]
        .into_iter()
        .flatten()
    {
        let dump = program.dump(DumpOptions::canonical());
        assert!(!dump.is_empty());
    }
}

fn suite_sources() -> Vec<String> {
    let dir = suite::default_suite_dir();
    let mut sources = Vec::new();
    for folder in ["pass", "pass-explicit", "fail", "early"] {
        let files = suite::read_folder(&dir, folder).unwrap_or_else(|message| panic!("{message}"));
        sources.extend(files.into_values());
    }
    sources
}

#[test]
fn every_prefix_of_every_suite_file() {
    let mut prefixes = 0usize;
    for source in suite_sources() {
        // Every char boundary of short files; a spread of 400 for long ones.
        let boundaries: Vec<usize> = source.char_indices().map(|(i, _)| i).collect();
        let step = boundaries.len().div_ceil(400).max(1);
        for &end in boundaries.iter().step_by(step) {
            exercise(&source[..end]);
            prefixes += 1;
        }
        exercise(&source);
    }
    println!("{prefixes} prefixes parsed");
    assert!(prefixes > 100_000);
}

#[test]
fn every_suffix_and_spliced_suite_files() {
    let sources = suite_sources();
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    for (index, source) in sources.iter().enumerate() {
        let boundaries: Vec<usize> = source.char_indices().map(|(i, _)| i).collect();
        if boundaries.is_empty() {
            continue;
        }
        // A few suffixes, and the head of this file joined to the tail of another.
        for _ in 0..4 {
            let cut = boundaries[rng.below(boundaries.len())];
            exercise(&source[cut..]);
            let other = &sources[rng.below(sources.len())];
            let other_cuts: Vec<usize> = other.char_indices().map(|(i, _)| i).collect();
            if let Some(&other_cut) = other_cuts.get(rng.below(other_cuts.len().max(1))) {
                exercise(&format!("{}{}", &source[..cut], &other[other_cut..]));
            }
        }
        // One character deleted, doubled or replaced.
        if index % 3 == 0 {
            for _ in 0..4 {
                let at = rng.below(boundaries.len());
                let start = boundaries[at];
                let end = boundaries.get(at + 1).copied().unwrap_or(source.len());
                let replacement = [
                    "", "((", "`", "${", "\\", "/", "'", "\n", "\u{2028}", "#", "0", "=>", "\\u{",
                    "?.",
                ];
                let piece = replacement[rng.below(replacement.len())];
                exercise(&format!("{}{}{}", &source[..start], piece, &source[end..]));
                exercise(&format!(
                    "{}{}{}",
                    &source[..end],
                    &source[start..end],
                    &source[end..]
                ));
            }
        }
    }
}

#[test]
fn pseudo_random_strings() {
    let fragments: &[&str] = &[
        "a",
        "b",
        "x1",
        "0",
        "1.5",
        "0x1f",
        "1n",
        "08",
        "1e3",
        "'s'",
        "\"t\"",
        "`",
        "${",
        "}",
        "{",
        "(",
        ")",
        "[",
        "]",
        ";",
        ",",
        ".",
        "?.",
        "...",
        ":",
        "?",
        "=",
        "=>",
        "==",
        "===",
        "+",
        "-",
        "*",
        "**",
        "/",
        "%",
        "++",
        "--",
        "<",
        ">",
        "<<",
        ">>>",
        "&",
        "|",
        "^",
        "!",
        "~",
        "&&",
        "||",
        "??",
        "+=",
        "**=",
        "??=",
        "&&=",
        "||=",
        "/=",
        "\n",
        " ",
        "\t",
        "\r\n",
        "\u{2028}",
        "\u{FEFF}",
        "var ",
        "let ",
        "const ",
        "function ",
        "function* ",
        "async ",
        "await ",
        "yield ",
        "class ",
        "extends ",
        "super",
        "static ",
        "new ",
        "new.target",
        "delete ",
        "typeof ",
        "void ",
        " in ",
        " of ",
        " instanceof ",
        "if ",
        "else ",
        "for ",
        "while ",
        "do ",
        "break ",
        "continue ",
        "return ",
        "throw ",
        "try ",
        "catch ",
        "finally ",
        "switch ",
        "case ",
        "default ",
        "with ",
        "this",
        "null",
        "true",
        "false",
        "import ",
        "export ",
        "from ",
        " as ",
        "get ",
        "set ",
        "#p",
        "eval",
        "arguments",
        "enum",
        "debugger",
        "'use strict';",
        "\\u0061",
        "\\u{62}",
        "\\",
        "\\u",
        "\\x",
        "'",
        "\"",
        "/*",
        "*/",
        "//",
        "<!--",
        "-->",
        "#!",
        "@",
        "#",
        "\u{0}",
        "\u{7f}",
        "\u{a0}",
        "\u{2029}",
        "\u{1F600}",
        "\u{D7FF}",
        "\u{FFFD}",
        "é",
        "π",
        "\u{200D}",
        "/[/]/",
        "/(?<n>a)\\k<n>/u",
        "/a/gimsuyd",
        "/[\\p{L}--[a-z]]/v",
        "__proto__",
        "constructor",
        "prototype",
        "import.meta",
        "import(",
        "for await (",
        "static {",
        "async () => ",
        "label: ",
        "`a${",
        "}b`",
    ];
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for _ in 0..40_000 {
        let pieces = 1 + rng.below(24);
        let mut source = String::new();
        for _ in 0..pieces {
            source.push_str(fragments[rng.below(fragments.len())]);
        }
        exercise(&source);
    }
    // Arbitrary code points, including controls and unassigned ones.
    for _ in 0..20_000 {
        let length = rng.below(40);
        let source: String = (0..length)
            .map(|_| {
                let range = [0x80u32, 0x80, 0x800, 0x3000, 0x11_0000][rng.below(5)];
                char::from_u32(rng.below(range as usize) as u32).unwrap_or('\u{FFFD}')
            })
            .collect();
        exercise(&source);
    }
}

/// `open` repeated `n` times, `middle`, then `close` repeated `n` times.
fn nested(open: &str, middle: &str, close: &str, n: usize) -> String {
    let mut source = String::with_capacity((open.len() + close.len()) * n + middle.len());
    for _ in 0..n {
        source.push_str(open);
    }
    source.push_str(middle);
    for _ in 0..n {
        source.push_str(close);
    }
    source
}

const SHAPES: &[(&str, &str, &str)] = &[
    ("(", "1", ")"),
    ("{", "", "}"),
    ("[", "1", "]"),
    ("x={a:", "1", "}"),
    ("f(", "1", ")"),
    ("a[", "1", "]"),
    ("!", "x", ""),
    ("- -", "x", ""),
    ("typeof ", "x", ""),
    ("new ", "X", ""),
    ("await ", "x", ""),
    ("a?b:", "c", ""),
    ("a?", "b", ":c"),
    ("a=>", "a", ""),
    ("(a=", "1", ")=>1"),
    ("a=", "1", ""),
    ("a**", "a", ""),
    ("`${", "1", "}`"),
    ("f`${", "1", "}`"),
    ("function f(){", "", "}"),
    ("(function(){return ", "1", "})"),
    ("async()=>{", "", "}"),
    ("class A{m(){", "", "}}"),
    ("class A extends ", "B{}", "{}"),
    ("class A{a=", "1", "}"),
    ("class A{static{", "", "}}"),
    ("class A{[", "1", "](){}}"),
    ("if(a)", ";", ""),
    ("if(a);else ", ";", ""),
    ("for(;;)", ";", ""),
    ("for(a of b)", ";", ""),
    ("for(a in ", "b", ");"),
    ("while(a)", ";", ""),
    ("do ", ";", "while(a)"),
    ("with(a)", ";", ""),
    ("try{", "", "}catch(e){}"),
    ("try{}finally{", "", "}"),
    ("switch(a){case 1:", "", "}"),
    ("switch(", "a", "){}"),
    ("[...", "a", "]"),
    ("({...", "a", "})"),
    ("a?.(", "1", ")"),
    ("1+(", "1", ")"),
    ("a||(", "1", ")"),
    ("(1,", "1", ")"),
    ("import(", "1", ")"),
    ("x={get a(){return ", "1", "}}"),
    ("({a(b=", "1", "){}})"),
    ("yield ", "1", ""),
];

#[test]
fn deep_nesting_is_an_error_not_a_stack_overflow() {
    for &(open, middle, close) in SHAPES {
        for levels in [10_000, 100_000] {
            let source = nested(open, middle, close, levels);
            assert!(
                parse_script(&source).is_err(),
                "{levels} x {open:?} parsed as a script"
            );
            assert!(
                parse_module(&source).is_err(),
                "{levels} x {open:?} parsed as a module"
            );
        }
        // The unclosed half alone must fail cleanly too.
        assert!(
            parse_script(&open.repeat(10_000)).is_err(),
            "{open:?} unclosed parsed"
        );
    }
    let errors = parse_script(&nested("(", "1", ")", 10_000)).unwrap_err();
    assert_eq!(errors[0].message, "Program is nested too deeply");
    let errors = parse_script(&nested("{", "", "}", 10_000)).unwrap_err();
    assert_eq!(errors[0].message, "Program is nested too deeply");
}

#[test]
fn deep_nesting_in_patterns_and_labels() {
    let levels = 10_000;
    for (prefix, open, middle, close, suffix) in [
        ("var ", "[", "a", "]", "=1"),
        ("var ", "{a:", "a", "}", "=1"),
        ("function f(", "[", "a", "]", "){}"),
        ("(", "[", "a", "]", ")=>1"),
        ("", "[", "a", "]", "=1"),
        ("(", "{a:", "a", "}", "=1)"),
        ("for(", "[", "a", "]", " of b);"),
        ("try{}catch(", "[", "a", "]", "){}"),
        ("async function f(){", "await ", "a", "", "}"),
        ("function*g(){", "yield ", "a", "", "}"),
        ("class A{#a;m(){", "#a in ", "b", "", "}}"),
    ] {
        let source = format!("{prefix}{}{suffix}", nested(open, middle, close, levels));
        assert!(parse_script(&source).is_err(), "{levels} x {open:?} parsed");
    }
    // Distinct labels, so the only possible error is the depth.
    let mut labels = String::new();
    for i in 0..levels {
        labels.push_str(&format!("l{i}:"));
    }
    labels.push(';');
    assert!(parse_script(&labels).is_err());
}

#[test]
fn regular_expressions_nest_without_recursion() {
    // The pattern validator keeps its own stack: groups and classes of any
    // depth are checked, accepted when well formed and refused when not.
    let levels = 100_000;
    for (open, close, flags) in [
        ("(", ")", ""),
        ("(?:", ")", "u"),
        ("(?<=", ")", ""),
        ("[", "]", "v"),
        ("[a&&", "]", "v"),
    ] {
        let good = format!("/{}/{flags}", nested(open, "a", close, levels));
        assert!(parse_script(&good).is_ok(), "{levels} x {open:?} refused");
        let unclosed = format!("/{}a/{flags}", open.repeat(levels));
        assert!(
            parse_script(&unclosed).is_err(),
            "{levels} x {open:?} unclosed accepted"
        );
    }
}

#[test]
fn nesting_within_the_limit_is_accepted_on_any_stack() {
    // 700 levels of parentheses need the deep stack; the answer is the same
    // from a thread with a small one.
    let parens = nested("(", "1", ")", 700);
    let blocks = nested("{", "", "}", 2_000);
    let arrays = nested("[", "1", "]", 700);
    let functions = nested("function f(){", "", "}", 1_000);
    assert!(u32::try_from(700 * 3).unwrap() < MAX_NESTING_DEPTH);
    let handle = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            for source in [&parens, &blocks, &arrays, &functions] {
                let program = parse_script(source).unwrap_or_else(|errors| panic!("{}", errors[0]));
                assert!(program.node_count() > 700);
                // The printer walks the tree without recursion.
                assert!(program.dump(DumpOptions::default()).lines().count() > 700);
            }
        })
        .unwrap();
    handle.join().unwrap();
}

#[test]
fn long_chains_are_not_nesting() {
    // Operator, member and call chains are loops in the parser: any length.
    let n = 200_000;
    let mut sum = String::from("a");
    let mut members = String::from("a");
    let mut calls = String::from("a");
    let mut commas = String::from("a");
    let mut statements = String::new();
    let mut elements = String::from("[");
    let mut template = String::from("`");
    for i in 0..n {
        sum.push_str(" + a");
        members.push_str(".b");
        calls.push_str("()");
        commas.push_str(", a");
        statements.push_str("a;\n");
        elements.push_str("a, ");
        template.push_str(if i % 2 == 0 { "${a}" } else { "x" });
    }
    elements.push(']');
    template.push('`');
    for source in [
        &sum,
        &members,
        &calls,
        &commas,
        &statements,
        &elements,
        &template,
    ] {
        let program = parse_script(source).unwrap_or_else(|errors| panic!("{}", errors[0]));
        assert!(program.node_count() > n);
        // Left-deep trees this tall must not overflow the printer either.
        assert!(program.dump(DumpOptions::canonical()).len() > n);
    }
    let mut optional = String::from("a");
    let mut assigns = String::new();
    for _ in 0..n {
        optional.push_str("?.b");
    }
    for i in 0..500 {
        assigns.push_str(&format!("a{i} = "));
    }
    assigns.push('1');
    assert!(parse_script(&optional).is_ok());
    assert!(parse_script(&assigns).is_ok());
}

#[test]
fn odd_inputs() {
    for source in [
        "",
        " ",
        "\u{FEFF}",
        "\0",
        "#!",
        "#!\n",
        "\\",
        "\\u",
        "\\u{",
        "\\u{}",
        "\\u{110000}",
        "\\uD800",
        "'\\uD800'",
        "'\\uDC00\\uD800'",
        "`\\uD800${'\\uDC00'}`",
        "a\u{D7FF}\u{E000}",
        "/",
        "/=",
        "/a/\\u0067",
        "/[",
        "/\\",
        "`${",
        "`${`${`${",
        "0x",
        "0b",
        "1e",
        "1_",
        ".",
        "..",
        "...",
        "?.",
        "#",
        "#a",
        "@",
        "<!--",
        "-->",
        "/*",
        "/**/-->",
        "'",
        "\"\\",
        "'\\\r\n",
        "\u{2028}",
        "9999999999999999999999999999999999999999999999999999",
        "0.0000000000000000000000000000000000000000000000000001e-400",
        "1e99999999999999999999",
        "0x1fffffffffffffffffffffffffffffffffffffffffffffffffffffn",
    ] {
        exercise(source);
    }
    // A long run of one character must not take quadratic time or deep stack.
    for piece in [
        "a", "1", " ", "\n", ";", "'", "\\", "/", "-", "+", "!", "=", ".", "`", "#", "*", "<",
        "\u{2028}",
    ] {
        exercise(&piece.repeat(50_000));
    }
}
