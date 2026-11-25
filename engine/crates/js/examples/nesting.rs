//! Calibration aid for the nesting limits: parses deeply nested programs of
//! many shapes and prints how many depth units and call-stack bytes one
//! level of each costs on this build.
//!
//! ```text
//! cargo run -p feather-js --example nesting --target-dir target/js
//! cargo run -p feather-js --example nesting --target-dir target/js --release
//! ```

use feather_js::{MAX_NESTING_DEPTH, SourceKind, nesting_stats};

/// Source text nested `n` levels deep: `open` repeated, `middle`, `close`
/// repeated. A `#` in `open` or `close` separates a part written once
/// (before the `#` in `open`, after it in `close`) from the repeated part.
fn nest(open: &str, middle: &str, close: &str, n: usize) -> String {
    let (prefix, open) = open.split_once('#').unwrap_or(("", open));
    let (close, suffix) = close.split_once('#').unwrap_or((close, ""));
    format!(
        "{prefix}{}{middle}{}{suffix}",
        open.repeat(n),
        close.repeat(n)
    )
}

fn main() {
    let shapes: &[(&str, &str, &str, &str)] = &[
        ("parentheses", "(", "1", ")"),
        ("array literals", "[", "1", "]"),
        ("object literals", "x={a:", "1", "}"),
        ("blocks", "{", "", "}"),
        ("calls", "f(", "1", ")"),
        ("index", "a[", "1", "]"),
        ("unary !", "!", "x", ""),
        ("unary typeof", "typeof ", "x", ""),
        ("new", "new ", "X", ""),
        ("conditional", "a?b:", "c", ""),
        ("arrow chain", "a=>", "a", ""),
        ("arrow params", "(a=", "1", ")=>1"),
        ("assignment chain", "a=", "1", ""),
        ("exponent", "a**", "a", ""),
        ("templates", "`${", "1", "}`"),
        ("functions", "function f(){", "", "}"),
        ("function expressions", "(function(){return ", "1", "})"),
        ("async arrows", "async()=>{", "", "}"),
        ("generators", "function*g(){yield ", "1", "}"),
        ("classes", "class A{m(){", "", "}}"),
        ("class heritage", "class A extends ", "B{}", "{}"),
        ("class fields", "class A{a=", "1", "}"),
        ("static blocks", "class A{static{", "", "}}"),
        ("if", "if(a)", ";", ""),
        ("if else", "if(a);else ", ";", ""),
        ("for", "for(;;)", ";", ""),
        ("for of", "for(a of b)", ";", ""),
        ("while", "while(a)", ";", ""),
        ("do while", "do ", ";", "while(a)"),
        ("try", "try{", "", "}catch(e){}"),
        ("switch", "switch(a){case 1:", "", "}"),
        ("with", "with(a)", ";", ""),
        ("array bindings", "var #[", "a", "]#=1"),
        ("object bindings", "var #{a:", "a", "}#=1"),
        ("array parameters", "function f(#[", "a", "]#){}"),
        ("array arrow params", "(#[", "a", "]#)=>1"),
        ("array assignment", "[", "a", "]#=1"),
        ("object assignment", "(#{a:", "a", "}#=1)"),
        ("spread", "[...", "a", "]"),
        ("optional calls", "a?.(", "1", ")"),
        ("member of paren", "(", "a", ").b"),
        ("binary right nest", "1+(", "1", ")"),
        ("logical right nest", "a||(", "1", ")"),
        ("comma in parens", "(1,", "1", ")"),
        ("tagged templates", "f`${", "1", "}`"),
        ("dynamic import", "import(", "1", ")"),
        ("yield in generator", "function*g(){", "", "}"),
        ("delete", "delete ", "a.b", ""),
        ("void +", "void +", "a", ""),
        ("await", "async function f(){#await ", "a", "#}"),
    ];
    let levels = 150;
    println!(
        "{:<24} {:>6} {:>10} {:>12} {:>12}",
        "shape", "ok", "units/lvl", "bytes/lvl", "bytes/unit"
    );
    let mut worst_per_unit = 0.0f64;
    let mut worst_name = "";
    for &(name, open, middle, close) in shapes {
        // The difference between two depths cancels the fixed overhead.
        let small = nesting_stats(&nest(open, middle, close, levels), SourceKind::Script);
        let large = nesting_stats(&nest(open, middle, close, 2 * levels), SourceKind::Script);
        let (Some((ok_small, small)), Some((ok_large, large))) = (small, large) else {
            println!("{name:<24} could not start the parser thread");
            continue;
        };
        let units = (large.depth - small.depth) as f64 / levels as f64;
        let bytes = (large.stack_bytes - small.stack_bytes) as f64 / levels as f64;
        let per_unit = if units > 0.0 { bytes / units } else { 0.0 };
        if per_unit > worst_per_unit {
            worst_per_unit = per_unit;
            worst_name = name;
        }
        println!(
            "{name:<24} {:>6} {units:>10.2} {bytes:>12.0} {per_unit:>12.0}",
            if ok_small && ok_large { "yes" } else { "NO" }
        );
    }
    println!();
    println!("worst case: {worst_per_unit:.0} bytes per depth unit ({worst_name})");
    println!(
        "MAX_NESTING_DEPTH = {MAX_NESTING_DEPTH} needs at most {:.1} MiB of stack on this build",
        worst_per_unit * f64::from(MAX_NESTING_DEPTH) / (1024.0 * 1024.0)
    );
}
