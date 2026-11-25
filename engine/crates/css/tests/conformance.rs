use std::fs;
use std::path::{Path, PathBuf};

use feather_css::{
    AtRule, BlockItem, BlockKind, Color, ComponentValue, CssArena, CvRange, Declaration,
    DeclarationItem, ParseError, QualifiedRule, Rule, RuleItem, Token, parse_an_plus_b,
    parse_block_contents, parse_color, parse_component_value, parse_component_value_list,
    parse_declaration, parse_declaration_list, parse_rule, parse_rule_list, parse_stylesheet,
    parse_stylesheet_bytes,
};
use serde_json::{Value, json};

fn conformance_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/css-parsing-tests")
}

fn load_pairs(filename: &str) -> Vec<(Value, Value)> {
    let path = conformance_dir().join(filename);
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    let arr: Vec<Value> = serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("failed to parse JSON {}: {e}", path.display()));
    assert_eq!(
        arr.len() % 2,
        0,
        "expected even number of elements in {filename}"
    );
    arr.chunks_exact(2)
        .map(|chunk| (chunk[0].clone(), chunk[1].clone()))
        .collect()
}

fn num_to_json(v: f64) -> Value {
    let v = if v == 0.0 { 0.0 } else { v };
    if v.fract() == 0.0 && v >= (i64::MIN as f64) && v <= (i64::MAX as f64) {
        json!(v as i64)
    } else {
        json!(v)
    }
}

fn push_cv_json(out: &mut Vec<Value>, cv: ComponentValue, arena: &CssArena) {
    match cv {
        ComponentValue::Token(tok) => push_token_json(out, tok, arena),
        ComponentValue::SimpleBlock { kind, body } => {
            let tag = match kind {
                BlockKind::Curly => "{}",
                BlockKind::Square => "[]",
                BlockKind::Paren => "()",
            };
            let mut arr = vec![json!(tag)];
            push_cv_range_json(&mut arr, body, arena);
            out.push(Value::Array(arr));
        }
        ComponentValue::Function { name, args } => {
            let mut arr = vec![json!("function"), json!(arena.str(name))];
            push_cv_range_json(&mut arr, args, arena);
            out.push(Value::Array(arr));
        }
    }
}

fn push_cv_range_json(out: &mut Vec<Value>, range: CvRange, arena: &CssArena) {
    for &cv in arena.values(range) {
        push_cv_json(out, cv, arena);
    }
}

fn cv_range_to_json_array(range: CvRange, arena: &CssArena) -> Value {
    let mut arr = Vec::new();
    push_cv_range_json(&mut arr, range, arena);
    Value::Array(arr)
}

fn push_token_json(out: &mut Vec<Value>, tok: Token, arena: &CssArena) {
    match tok {
        Token::Ident(id) => out.push(json!(["ident", arena.str(id)])),
        Token::AtKeyword(id) => out.push(json!(["at-keyword", arena.str(id)])),
        Token::IdHash(id) => out.push(json!(["hash", arena.str(id), "id"])),
        Token::Hash(id) => out.push(json!(["hash", arena.str(id), "unrestricted"])),
        Token::String(id) => out.push(json!(["string", arena.str(id)])),
        Token::UnterminatedString(id) => {
            out.push(json!(["string", arena.str(id)]));
            out.push(json!(["error", "eof-in-string"]));
        }
        Token::BadString => out.push(json!(["error", "bad-string"])),
        Token::Url(id) => out.push(json!(["url", arena.str(id)])),
        Token::UnterminatedUrl(id) => {
            out.push(json!(["url", arena.str(id)]));
            out.push(json!(["error", "eof-in-url"]));
        }
        Token::BadUrl => out.push(json!(["error", "bad-url"])),
        Token::Delim(c) => out.push(json!(c.to_string())),
        Token::Number(num) => {
            let nv = arena.number(num);
            let ty = if nv.is_integer { "integer" } else { "number" };
            out.push(json!([
                "number",
                arena.str(nv.repr),
                num_to_json(nv.value),
                ty
            ]));
        }
        Token::Percentage(num) => {
            let nv = arena.number(num);
            let ty = if nv.is_integer { "integer" } else { "number" };
            out.push(json!([
                "percentage",
                arena.str(nv.repr),
                num_to_json(nv.value),
                ty
            ]));
        }
        Token::Dimension { num, unit } => {
            let nv = arena.number(num);
            let ty = if nv.is_integer { "integer" } else { "number" };
            out.push(json!([
                "dimension",
                arena.str(nv.repr),
                num_to_json(nv.value),
                ty,
                arena.str(unit)
            ]));
        }
        Token::UnicodeRange { start, end } => out.push(json!(["unicode-range", start, end])),
        Token::IncludeMatch => out.push(json!("~=")),
        Token::DashMatch => out.push(json!("|=")),
        Token::PrefixMatch => out.push(json!("^=")),
        Token::SuffixMatch => out.push(json!("$=")),
        Token::SubstringMatch => out.push(json!("*=")),
        Token::Column => out.push(json!("||")),
        Token::Whitespace => out.push(json!(" ")),
        Token::Cdo => out.push(json!("<!--")),
        Token::Cdc => out.push(json!("-->")),
        Token::Colon => out.push(json!(":")),
        Token::Semicolon => out.push(json!(";")),
        Token::Comma => out.push(json!(",")),
        Token::CloseCurly => out.push(json!(["error", "}"])),
        Token::CloseSquare => out.push(json!(["error", "]"])),
        Token::CloseParen => out.push(json!(["error", ")"])),
        Token::Function(id) => out.push(json!(["function", arena.str(id)])),
        Token::OpenCurly => out.push(json!("{")),
        Token::OpenSquare => out.push(json!("[")),
        Token::OpenParen => out.push(json!("(")),
    }
}

fn error_to_json(err: ParseError) -> Value {
    match err {
        ParseError::Empty => json!(["error", "empty"]),
        ParseError::Invalid => json!(["error", "invalid"]),
        ParseError::ExtraInput => json!(["error", "extra-input"]),
    }
}

fn at_rule_to_json(r: AtRule, arena: &CssArena) -> Value {
    let prelude = cv_range_to_json_array(r.prelude, arena);
    let block = match r.block {
        Some(b) => cv_range_to_json_array(b, arena),
        None => Value::Null,
    };
    json!(["at-rule", arena.str(r.name), prelude, block])
}

fn qualified_rule_to_json(r: QualifiedRule, arena: &CssArena) -> Value {
    json!([
        "qualified rule",
        cv_range_to_json_array(r.prelude, arena),
        cv_range_to_json_array(r.block, arena)
    ])
}

fn rule_to_json(r: Rule, arena: &CssArena) -> Value {
    match r {
        Rule::At(a) => at_rule_to_json(a, arena),
        Rule::Qualified(q) => qualified_rule_to_json(q, arena),
    }
}

fn rule_item_to_json(item: RuleItem, arena: &CssArena) -> Value {
    match item {
        RuleItem::Rule(r) => rule_to_json(r, arena),
        RuleItem::Invalid => json!(["error", "invalid"]),
    }
}

fn decl_to_json(d: Declaration, arena: &CssArena) -> Value {
    json!([
        "declaration",
        arena.str(d.name),
        cv_range_to_json_array(d.value, arena),
        d.important
    ])
}

fn decl_item_to_json(item: DeclarationItem, arena: &CssArena) -> Value {
    match item {
        DeclarationItem::Declaration(d) => decl_to_json(d, arena),
        DeclarationItem::AtRule(a) => at_rule_to_json(a, arena),
        DeclarationItem::Invalid => json!(["error", "invalid"]),
    }
}

fn block_item_to_json(item: BlockItem, arena: &CssArena) -> Value {
    match item {
        BlockItem::Declaration(d) => decl_to_json(d, arena),
        BlockItem::AtRule(a) => at_rule_to_json(a, arena),
        BlockItem::QualifiedRule(q) => qualified_rule_to_json(q, arena),
        BlockItem::Invalid => json!(["error", "invalid"]),
    }
}

fn json_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => {
            if let (Some(xf), Some(yf)) = (x.as_f64(), y.as_f64()) {
                (xf - yf).abs() <= 1e-12 * xf.abs().max(yf.abs()).max(1.0)
            } else {
                x == y
            }
        }
        (Value::Array(xs), Value::Array(ys)) => {
            xs.len() == ys.len() && xs.iter().zip(ys.iter()).all(|(x, y)| json_eq(x, y))
        }
        (Value::Object(xm), Value::Object(ym)) => {
            xm.len() == ym.len()
                && xm
                    .iter()
                    .all(|(k, v)| ym.get(k).is_some_and(|yv| json_eq(v, yv)))
        }
        _ => false,
    }
}

fn run_suite_with<F, C>(filename: &str, mut eval: F, eq: C) -> (usize, usize)
where
    F: FnMut(&Value) -> Value,
    C: Fn(&Value, &Value) -> bool,
{
    let pairs = load_pairs(filename);
    let total = pairs.len();
    let mut passed = 0;
    for (idx, (input, expected)) in pairs.iter().enumerate() {
        let actual = eval(input);
        if eq(&actual, expected) {
            passed += 1;
        } else {
            eprintln!(
                "FAIL {filename}#{idx}:\n  input:    {input}\n  expected: {expected}\n  actual:   {actual}"
            );
        }
    }
    println!("{filename}: {passed}/{total}");
    (passed, total)
}

fn run_suite<F>(filename: &str, eval: F) -> (usize, usize)
where
    F: FnMut(&Value) -> Value,
{
    run_suite_with(filename, eval, json_eq)
}

/// Compares serialized CSS color outputs with exact token/formatting structure and
/// a `1e-6` numeric channel tolerance (matching `generate_color_json.py`'s `round(v + 1e-7, 6)`).
fn color_json_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::String(sa), Value::String(sb)) => color_str_eq(sa, sb),
        (Value::Array(xs), Value::Array(ys)) => {
            xs.len() == ys.len() && xs.iter().zip(ys.iter()).all(|(x, y)| color_json_eq(x, y))
        }
        _ => false,
    }
}

fn color_str_eq(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let ta = feather_css::tokenize_with_options(a, false);
    let tb = feather_css::tokenize_with_options(b, false);
    if ta.tokens.len() != tb.tokens.len() {
        return false;
    }
    ta.tokens
        .iter()
        .zip(tb.tokens.iter())
        .all(|(&x, &y)| match (x, y) {
            (Token::Number(nx), Token::Number(ny)) => {
                (ta.arena.number(nx).value - tb.arena.number(ny).value).abs() <= 1.001e-6
            }
            (Token::Ident(ix), Token::Ident(iy)) | (Token::Function(ix), Token::Function(iy)) => {
                ta.arena.str(ix) == tb.arena.str(iy)
            }
            _ => x == y,
        })
}

#[test]
fn css_parsing_tests_conformance() {
    let mut required_passed = 0usize;
    let mut required_total = 0usize;

    let mut record_req = |(p, t): (usize, usize)| {
        required_passed += p;
        required_total += t;
    };

    record_req(run_suite("component_value_list.json", |input| {
        let s = input.as_str().expect("string input");
        let list = parse_component_value_list(s);
        cv_range_to_json_array(list.values, &list.arena)
    }));

    record_req(run_suite("one_component_value.json", |input| {
        let s = input.as_str().expect("string input");
        let parsed = parse_component_value(s);
        match parsed.result {
            Ok(cv) => {
                let mut arr = Vec::new();
                push_cv_json(&mut arr, cv, &parsed.arena);
                arr.into_iter().next().unwrap_or(Value::Null)
            }
            Err(e) => error_to_json(e),
        }
    }));

    record_req(run_suite("declaration_list.json", |input| {
        let s = input.as_str().expect("string input");
        let list = parse_declaration_list(s);
        Value::Array(
            list.items
                .into_iter()
                .map(|i| decl_item_to_json(i, &list.arena))
                .collect(),
        )
    }));

    record_req(run_suite("one_declaration.json", |input| {
        let s = input.as_str().expect("string input");
        let parsed = parse_declaration(s);
        match parsed.result {
            Ok(d) => decl_to_json(d, &parsed.arena),
            Err(e) => error_to_json(e),
        }
    }));

    record_req(run_suite("one_rule.json", |input| {
        let s = input.as_str().expect("string input");
        let parsed = parse_rule(s);
        match parsed.result {
            Ok(r) => rule_to_json(r, &parsed.arena),
            Err(e) => error_to_json(e),
        }
    }));

    record_req(run_suite("rule_list.json", |input| {
        let s = input.as_str().expect("string input");
        let list = parse_rule_list(s);
        Value::Array(
            list.rules
                .into_iter()
                .map(|r| rule_item_to_json(r, &list.arena))
                .collect(),
        )
    }));

    record_req(run_suite("stylesheet.json", |input| {
        let s = input.as_str().expect("string input");
        let sheet = parse_stylesheet(s);
        Value::Array(
            sheet
                .rules
                .into_iter()
                .map(|r| rule_item_to_json(r, &sheet.arena))
                .collect(),
        )
    }));

    record_req(run_suite("An+B.json", |input| {
        let s = input.as_str().expect("string input");
        match parse_an_plus_b(s) {
            Some(ab) => json!([ab.a, ab.b]),
            None => Value::Null,
        }
    }));

    println!("REQUIRED TOTAL (8 files): {required_passed}/{required_total}");

    let mut optional_syntax_passed = 0usize;
    let mut optional_syntax_total = 0usize;

    let (pb, tb) = run_suite("blocks_contents.json", |input| {
        let s = input.as_str().expect("string input");
        let contents = parse_block_contents(s);
        Value::Array(
            contents
                .items
                .into_iter()
                .map(|i| block_item_to_json(i, &contents.arena))
                .collect(),
        )
    });
    optional_syntax_passed += pb;
    optional_syntax_total += tb;

    let (psb, tsb) = run_suite("stylesheet_bytes.json", |input| {
        let obj = input.as_object().expect("object input");
        let raw_str = obj
            .get("css_bytes")
            .and_then(Value::as_str)
            .expect("css_bytes");
        let bytes: Vec<u8> = raw_str.chars().map(|c| c as u8).collect();
        let protocol = obj.get("protocol_encoding").and_then(Value::as_str);
        let environment = obj.get("environment_encoding").and_then(Value::as_str);
        let decoded = parse_stylesheet_bytes(&bytes, protocol, environment);
        let rules = Value::Array(
            decoded
                .stylesheet
                .rules
                .into_iter()
                .map(|r| rule_item_to_json(r, &decoded.stylesheet.arena))
                .collect(),
        );
        json!([rules, decoded.encoding.name()])
    });
    optional_syntax_passed += psb;
    optional_syntax_total += tsb;

    let color_files = [
        "color_keywords_3.json",
        "color_keywords_4.json",
        "color_hexadecimal_3.json",
        "color_hexadecimal_4.json",
        "color_hsl_3.json",
        "color_hsl_4.json",
        "color_hwb_4.json",
        "color_function_4.json",
        "color_lab_4.json",
        "color_lch_4.json",
        "color_oklab_4.json",
        "color_oklch_4.json",
    ];

    let mut color_passed = 0usize;
    let mut color_total = 0usize;
    for file in color_files {
        let (p, t) = run_suite_with(
            file,
            |input| {
                let s = input.as_str().expect("string input");
                match parse_color(s) {
                    Some(c) => Value::String(c.to_css_string()),
                    None => Value::Null,
                }
            },
            color_json_eq,
        );
        color_passed += p;
        color_total += t;
    }

    let (p5, t5) = run_suite_with(
        "color_functions_5.json",
        |input| {
            let s = input.as_str().expect("string input");
            match parse_color(s) {
                Some(Color::LightDark { light, dark }) => json!([
                    light.to_css_color5_component_string(),
                    dark.to_css_color5_component_string()
                ]),
                Some(c) => Value::String(c.to_css_string()),
                None if s
                    .trim_start()
                    .to_ascii_lowercase()
                    .starts_with("light-dark(") =>
                {
                    json!([null, null])
                }
                None => Value::Null,
            }
        },
        color_json_eq,
    );
    color_passed += p5;
    color_total += t5;

    let all_passed = required_passed + optional_syntax_passed + color_passed;
    let all_total = required_total + optional_syntax_total + color_total;
    println!("COLOR TOTAL (13 files, 1e-6 channel tol): {color_passed}/{color_total}");
    println!("GRAND TOTAL (all 23 css-parsing-tests): {all_passed}/{all_total}");
    println!(
        "size_of::<Token>() = {} bytes, size_of::<ComponentValue>() = {} bytes",
        std::mem::size_of::<Token>(),
        std::mem::size_of::<ComponentValue>()
    );
    assert_eq!(
        required_passed, required_total,
        "required conformance tests failed"
    );
    assert_eq!(
        optional_syntax_passed, optional_syntax_total,
        "optional syntax tests failed"
    );
    assert_eq!(color_passed, color_total, "color conformance tests failed");
}
