use feather_css::{
    Color, ComponentValue, Token, parse_an_plus_b, parse_block_contents, parse_color,
    parse_comma_separated_component_values, parse_component_value, parse_component_value_list,
    parse_declaration, parse_declaration_list, parse_forgiving_selector_list, parse_rule,
    parse_rule_list, parse_selector_list, parse_stylesheet, parse_stylesheet_bytes, tokenize,
};

#[test]
fn compact_type_sizes() {
    assert_eq!(std::mem::size_of::<Token>(), 12);
    assert_eq!(std::mem::size_of::<ComponentValue>(), 16);
}

#[test]
fn comma_separated_component_values_entry_point() {
    let parsed = parse_comma_separated_component_values("a, b c, rgb(1, 2, 3), ");
    assert_eq!(parsed.items.len(), 4);
    assert_eq!(parsed.arena.values(parsed.items[0]).len(), 1);
    assert_eq!(parsed.arena.values(parsed.items[1]).len(), 4); // " ", b, " ", c
    assert_eq!(parsed.arena.values(parsed.items[2]).len(), 2); // " ", rgb(...)
    assert_eq!(parsed.arena.values(parsed.items[3]).len(), 1); // " "

    let empty = parse_comma_separated_component_values("");
    assert_eq!(empty.items.len(), 1);
    assert!(parsed.arena.values(empty.items[0]).is_empty());
}

#[test]
fn deeply_nested_blocks_and_functions_do_not_overflow_stack() {
    const DEPTH: usize = 20_000;

    let nested_curly = "{".repeat(DEPTH) + &"}".repeat(DEPTH);
    let _ = parse_stylesheet(&nested_curly);
    let _ = parse_component_value_list(&nested_curly);
    let _ = parse_block_contents(&nested_curly);

    let nested_parens = "(".repeat(DEPTH) + &")".repeat(DEPTH);
    let _ = parse_component_value_list(&nested_parens);

    let nested_squares = "[".repeat(DEPTH) + &"]".repeat(DEPTH);
    let _ = parse_component_value_list(&nested_squares);

    let nested_fns = "f(".repeat(DEPTH) + &")".repeat(DEPTH);
    let _ = parse_component_value_list(&nested_fns);
    let _ = parse_declaration(&format!("a: {nested_fns}"));

    // Unclosed deeply nested blocks
    let unclosed = "{([f(".repeat(5_000);
    let _ = parse_stylesheet(&unclosed);
    let _ = parse_component_value_list(&unclosed);

    // Deeply nested functional selectors
    let nested_is = ":is(".repeat(500) + "div" + &")".repeat(500);
    let _ = parse_selector_list(&nested_is);
    let _ = parse_forgiving_selector_list(&nested_is);

    let nested_not = ":not(".repeat(500) + "div" + &")".repeat(500);
    assert!(parse_selector_list(&nested_not).is_err());

    // Deeply nested light-dark() colors
    let nested_ld = "light-dark(".repeat(200) + "red" + &", blue)".repeat(200);
    assert!(parse_color(&nested_ld).is_none());
}

#[test]
fn truncated_inputs_never_panic() {
    let samples = [
        "@charset \"utf-8\"; @media screen and (min-width: 10px) { a[href^=\"https://\" i]:is(.x, #y):nth-child(2n+1 of .z)::part(a):hover { color: oklch(50% 0.2 120deg / 50%); background: url('foo\\30 bar'); content: \"hello\\\nworld\"; unicode-range: U+00??, U+10-200; } }",
        "/* unclosed comment",
        "'unterminated string\\",
        "\"unterminated string\nnext",
        "url(a\\ b",
        "url(\x01bad\\)still-bad)",
        "color(display-p3 10% 20% 30% / 50%)",
        "light-dark(rgb(1, 2, 3), device-cmyk(0 50% 50% 0 / 0.5))",
        "svg|rect[xlink|href|=\"en\" i]::slotted(:has(> .a + .b))",
    ];

    for sample in samples {
        for (byte_idx, _) in sample.char_indices() {
            let prefix = &sample[..byte_idx];
            let _ = tokenize(prefix);
            let _ = parse_stylesheet(prefix);
            let _ = parse_rule_list(prefix);
            let _ = parse_rule(prefix);
            let _ = parse_declaration(prefix);
            let _ = parse_declaration_list(prefix);
            let _ = parse_block_contents(prefix);
            let _ = parse_component_value(prefix);
            let _ = parse_component_value_list(prefix);
            let _ = parse_comma_separated_component_values(prefix);
            let _ = parse_an_plus_b(prefix);
            let _ = parse_selector_list(prefix);
            let _ = parse_forgiving_selector_list(prefix);
            let _ = parse_color(prefix);
        }
    }
}

#[test]
fn deterministic_random_bytes_and_strings_never_panic() {
    let mut state: u64 = 0x5EED_C550_DEAD_BEEF;
    let mut next_u64 = || -> u64 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };

    let ascii_alphabet =
        b" \t\r\n\x0c\x00/*\\#'\"()[]{}:;,.+-~|^$*=!@%<>?uU0123456789abcdefABCDEFnN_";

    for i in 0..500 {
        let len = (next_u64() as usize) % 256;
        let mut raw_bytes = Vec::with_capacity(len);
        for _ in 0..len {
            let b = if i % 2 == 0 {
                (next_u64() & 0xFF) as u8
            } else {
                ascii_alphabet[(next_u64() as usize) % ascii_alphabet.len()]
            };
            raw_bytes.push(b);
        }

        let _ = parse_stylesheet_bytes(&raw_bytes, None, None);
        let _ = parse_stylesheet_bytes(&raw_bytes, Some("iso-8859-2"), Some("utf-16le"));

        let s = String::from_utf8_lossy(&raw_bytes);
        let _ = tokenize(&s);
        let _ = parse_stylesheet(&s);
        let _ = parse_rule_list(&s);
        let _ = parse_rule(&s);
        let _ = parse_declaration(&s);
        let _ = parse_declaration_list(&s);
        let _ = parse_block_contents(&s);
        let _ = parse_component_value(&s);
        let _ = parse_component_value_list(&s);
        let _ = parse_comma_separated_component_values(&s);
        let _ = parse_an_plus_b(&s);
        let _ = parse_selector_list(&s);
        let _ = parse_forgiving_selector_list(&s);
        let _ = parse_color(&s);
    }

    // Sanity check color parser extras (rgb/rgba/currentcolor)
    assert_eq!(parse_color("currentColor"), Some(Color::CurrentColor));
    assert_eq!(
        parse_color("rgb(255, 0, 128)").unwrap().to_css_string(),
        "rgb(255, 0, 128)"
    );
    assert_eq!(
        parse_color("rgba(100%, 0%, 50%, 0.5)")
            .unwrap()
            .to_css_string(),
        "rgba(255, 0, 127.5, 0.5)"
    );
    assert_eq!(
        parse_color("rgb(255 0 128 / 50%)").unwrap().to_css_string(),
        "rgba(255, 0, 128, 0.5)"
    );
}
