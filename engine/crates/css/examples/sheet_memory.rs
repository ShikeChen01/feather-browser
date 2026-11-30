//! Parses stylesheets and prints what their parsed form holds.
//!
//! ```text
//! cargo run --release -p feather-css --example sheet_memory --target-dir target/css -- a.css b.css
//! ```

use feather_css::{BlockKind, ComponentValue, CssArena, CvRange, Rule, RuleItem, Token, parse_stylesheet};

/// Declarations directly in a `{}` block: the `;`-separated parts that start
/// with `name:` and do not end in a block of their own (that is a rule).
fn declarations_in(arena: &CssArena, body: CvRange) -> usize {
    let mut count = 0;
    let mut segment: Vec<&ComponentValue> = Vec::new();
    let mut flush = |segment: &mut Vec<&ComponentValue>, is_rule: bool| {
        let mut words = segment
            .iter()
            .filter(|value| !matches!(value, ComponentValue::Token(Token::Whitespace)));
        if !is_rule
            && matches!(words.next(), Some(ComponentValue::Token(Token::Ident(_))))
            && matches!(words.next(), Some(ComponentValue::Token(Token::Colon)))
        {
            count += 1;
        }
        segment.clear();
    };
    for value in arena.values(body) {
        match value {
            ComponentValue::Token(Token::Semicolon) => flush(&mut segment, false),
            // `prelude { ... }` is a nested rule (a custom property's value
            // may hold a block too; those are rare enough to ignore here).
            ComponentValue::SimpleBlock {
                kind: BlockKind::Curly,
                ..
            } => flush(&mut segment, true),
            other => segment.push(other),
        }
    }
    flush(&mut segment, false);
    count
}

fn main() {
    let mut total_text = 0usize;
    let mut total_heap = 0usize;
    let mut total_declarations = 0usize;
    for path in std::env::args().skip(1) {
        let Ok(bytes) = std::fs::read(&path) else {
            eprintln!("{path}: cannot read");
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        let sheet = parse_stylesheet(&text);
        let arena = &sheet.arena;
        let mut whitespace = 0usize;
        let mut numeric = 0usize;
        let mut blocks = 0usize;
        let mut functions = 0usize;
        let mut declarations = 0usize;
        for rule in &sheet.rules {
            let RuleItem::Rule(rule) = rule else { continue };
            let (prelude, block) = match rule {
                Rule::At(at) => (at.prelude, at.block),
                Rule::Qualified(q) => (q.prelude, Some(q.block)),
            };
            let mut stack = vec![prelude];
            stack.extend(block);
            if let Some(block) = block {
                declarations += declarations_in(arena, block);
            }
            while let Some(range) = stack.pop() {
                for value in arena.values(range) {
                    match value {
                        ComponentValue::Token(Token::Whitespace) => whitespace += 1,
                        ComponentValue::Token(
                            Token::Number(_) | Token::Percentage(_) | Token::Dimension { .. },
                        ) => numeric += 1,
                        ComponentValue::Token(_) => {}
                        ComponentValue::SimpleBlock { kind, body } => {
                            if *kind == BlockKind::Curly {
                                declarations += declarations_in(arena, *body);
                            }
                            blocks += 1;
                            stack.push(*body);
                        }
                        ComponentValue::Function { args, .. } => {
                            functions += 1;
                            stack.push(*args);
                        }
                    }
                }
            }
        }
        let heap = sheet.heap_bytes();
        total_text += text.len();
        total_heap += heap;
        total_declarations += declarations;
        println!(
            "{path}: {} B text -> {heap} B parsed ({:.2}x), {declarations} declarations ({:.1} B each); rules {} (cap {}), values {} (ws {whitespace}, numeric {numeric}, blocks {blocks}, functions {functions}), numbers {}, strings {} ({} B, pool {} B)",
            text.len(),
            heap as f64 / text.len().max(1) as f64,
            heap as f64 / declarations.max(1) as f64,
            sheet.rules.len(),
            sheet.rules.capacity(),
            arena.value_count(),
            arena.number_count(),
            arena.string_count(),
            arena.strings().text_bytes(),
            arena.strings().heap_bytes(),
        );
    }
    println!(
        "total: {total_text} B text -> {total_heap} B parsed ({:.2}x), {total_declarations} declarations ({:.1} B each)",
        total_heap as f64 / total_text.max(1) as f64,
        total_heap as f64 / total_declarations.max(1) as f64
    );
}
