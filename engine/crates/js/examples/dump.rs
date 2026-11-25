//! Prints the syntax tree of a file, or the error.
//!
//! ```text
//! cargo run -p feather-js --example dump --target-dir target/js -- file.js [--module] [--no-spans] [--no-parens] [--canonical]
//! cargo run -p feather-js --release --example dump --target-dir target/js -- file.js --stats
//! ```
//!
//! `--stats` prints the size of the tree and the parse time instead, and
//! the figures about its shape that `DESIGN.md` uses: how many nodes of
//! which kind, how much of the source lies inside functions, how many names
//! and strings are ASCII, and an estimate of the size of register bytecode
//! for the same program.

use feather_js::{DumpOptions, NodeId, NodeKind, Program, parse_module, parse_script};
use std::collections::BTreeMap;

/// Rough number of register-machine instructions a node compiles to, in
/// tenths. Local variables are registers and cost nothing; about half of the
/// identifier references in real programs are globals or captured variables,
/// which need a load. Statements that only group (blocks, expression
/// statements, declarations) cost nothing; jumps count one each.
fn instruction_tenths(kind: &NodeKind) -> u32 {
    use NodeKind::*;
    match kind {
        Invalid | Script { .. } | Module { .. } | Paren { .. } | Sequence { .. } => 0,
        Block { .. } | FunctionBody { .. } | ExprStmt { .. } | Empty | VarDecl { .. } => 0,
        Name(_) | PrivateName(_) | BindingIdent(_) | Elision | TemplateElement { .. } => 0,
        ForHead { .. } | ClassBody { .. } | Labeled { .. } | Debugger => 0,
        ImportDecl { .. } | ModuleRequest { .. } | ImportAttribute { .. } => 0,
        ImportDefault { .. } | ImportNamespace { .. } | ImportNamed { .. } => 0,
        ExportNamed { .. } | ExportSpecifier { .. } | ExportAll { .. } => 0,
        ExportDecl { .. } | ExportDefault { .. } => 0,
        Ident(_) | Declarator { .. } => 5,
        This | Super | NewTarget | ImportMeta | Null | Bool(_) | Number(_) | BigInt(_) => 10,
        String(_) | RegExp { .. } | Template { .. } | Member { .. } | Index { .. } => 10,
        PrivateMember { .. } | PrivateIn { .. } | Unary { .. } | Update { .. } => 10,
        Binary { .. } | Assign { .. } | Spread { .. } | Rest { .. } | Property { .. } => 10,
        Object { .. } | OptionalChain { .. } | WithDefault { .. } | Return { .. } => 10,
        Break { .. } | Continue { .. } | Throw { .. } | Catch { .. } | Switch { .. } => 10,
        ArrayPattern { .. } | ObjectPattern { .. } | With { .. } => 10,
        Call { .. } | New { .. } | If { .. } | ImportCall { .. } => 15,
        Logical { .. } | Conditional { .. } | Array { .. } | TaggedTemplate { .. } => 20,
        For { .. } | While { .. } | DoWhile { .. } | Try { .. } | Case { .. } => 20,
        Yield { .. } | Await { .. } | ClassMethod { .. } | ClassField { .. } => 20,
        StaticBlock { .. } => 20,
        // A closure is created, and the function has an entry and a return.
        Function(_) | Arrow(_) | FunctionDecl(_) | Class { .. } | ClassDecl { .. } => 30,
        ForIn { .. } | ForOf { .. } => 40,
    }
}

/// Children of a node, for a walk from the root (the arena also holds nodes
/// that the parser orphaned).
fn children(program: &Program, id: NodeId, out: &mut Vec<NodeId>) {
    use NodeKind::*;
    let lists = |list, out: &mut Vec<NodeId>| out.extend_from_slice(program.list(list));
    match program.kind(id) {
        Script { body } | Module { body } | Block { body } | FunctionBody { body } => {
            lists(body, out)
        }
        StaticBlock { body } => lists(body, out),
        Template { parts } => lists(parts, out),
        Array { elements, .. } | ArrayPattern { elements } => lists(elements, out),
        Object { properties, .. } | ObjectPattern { properties } => lists(properties, out),
        Sequence { expressions } => lists(expressions, out),
        VarDecl { declarations, .. } => lists(declarations, out),
        ClassBody { members } => lists(members, out),
        TaggedTemplate { tag, quasi } => out.extend([tag, quasi]),
        Property { key, value, .. } => out.extend([key, value]),
        Function(func) | Arrow(func) | FunctionDecl(func) => {
            let data = program.function(func);
            lists(data.params, out);
            out.push(data.body);
        }
        Class {
            name,
            superclass,
            body,
        }
        | ClassDecl {
            name,
            superclass,
            body,
        } => {
            out.extend(name);
            out.extend(superclass);
            out.push(body);
        }
        Unary { argument, .. }
        | Update { argument, .. }
        | Spread { argument }
        | Await { argument }
        | Rest { argument }
        | Throw { argument } => out.push(argument),
        Binary { left, right, .. } | Logical { left, right, .. } => out.extend([left, right]),
        Assign { target, value, .. } => out.extend([target, value]),
        Conditional {
            test,
            consequent,
            alternate,
        } => out.extend([test, consequent, alternate]),
        Call {
            callee, arguments, ..
        }
        | New { callee, arguments } => {
            out.push(callee);
            lists(arguments, out);
        }
        Member { object, .. } | PrivateMember { object, .. } | PrivateIn { object, .. } => {
            out.push(object)
        }
        Index { object, index, .. } => out.extend([object, index]),
        OptionalChain { expr } | Paren { expr } | ExprStmt { expr, .. } => out.push(expr),
        Yield { argument, .. } | Return { argument } => out.extend(argument),
        ImportCall { source, options } => {
            out.push(source);
            out.extend(options);
        }
        WithDefault { target, default } => out.extend([target, default]),
        Declarator { target, init } => {
            out.push(target);
            out.extend(init);
        }
        ClassMethod { key, value, .. } => out.extend([key, value]),
        ClassField { key, value, .. } => {
            out.push(key);
            out.extend(value);
        }
        If {
            test,
            consequent,
            alternate,
        } => {
            out.extend([test, consequent]);
            out.extend(alternate);
        }
        For { head, body } => out.extend([head, body]),
        ForHead { init, test, update } => {
            out.extend(init);
            out.extend(test);
            out.extend(update);
        }
        ForIn { left, right, body }
        | ForOf {
            left, right, body, ..
        } => out.extend([left, right, body]),
        While { test, body } | DoWhile { body, test } => out.extend([test, body]),
        Try {
            block,
            handler,
            finalizer,
        } => {
            out.push(block);
            out.extend(handler);
            out.extend(finalizer);
        }
        Catch { param, body } => {
            out.extend(param);
            out.push(body);
        }
        Switch {
            discriminant,
            cases,
        } => {
            out.push(discriminant);
            lists(cases, out);
        }
        Case { test, body } => {
            out.extend(test);
            lists(body, out);
        }
        Labeled { body, .. } => out.push(body),
        With { object, body } => out.extend([object, body]),
        ImportDecl {
            specifiers,
            request,
        } => {
            lists(specifiers, out);
            out.push(request);
        }
        ModuleRequest { attributes, .. } => lists(attributes, out),
        ExportNamed {
            specifiers,
            request,
        } => {
            lists(specifiers, out);
            out.extend(request);
        }
        ExportAll { request, .. } => out.push(request),
        ExportDecl { declaration } | ExportDefault { declaration } => out.push(declaration),
        _ => {}
    }
}

fn shape_stats(program: &Program, source_len: usize) {
    // Walk from the root with an explicit stack: operator chains are deep.
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    let mut reachable = 0usize;
    let mut tenths = 0u64;
    let mut pending = vec![program.root];
    while let Some(id) = pending.pop() {
        let kind = program.kind(id);
        reachable += 1;
        tenths += u64::from(instruction_tenths(&kind));
        let name = format!("{kind:?}");
        let name = name.split([' ', '(', '{']).next().unwrap_or("").to_string();
        *kinds.entry(name).or_default() += 1;
        children(program, id, &mut pending);
    }
    println!(
        "reachable   {reachable:>10} nodes  ({:.1} source bytes per node)",
        source_len as f64 / reachable.max(1) as f64
    );
    let mut ordered: Vec<_> = kinds.into_iter().collect();
    ordered.sort_by(|a, b| b.1.cmp(&a.1));
    let top: Vec<String> = ordered
        .iter()
        .take(12)
        .map(|(name, count)| format!("{name} {:.1}%", *count as f64 * 100.0 / reachable as f64))
        .collect();
    println!("node kinds  {}", top.join(", "));

    // Source bytes inside a function body, and inside one that is itself
    // inside a function (what stays when every file was wrapped in one).
    let mut spans: Vec<(u32, u32)> = program
        .functions()
        .iter()
        .map(|f| {
            let span = program.span(f.body);
            (span.start, span.end)
        })
        .collect();
    spans.sort_unstable_by_key(|&(start, end)| (start, std::cmp::Reverse(end)));
    let (mut covered, mut end) = (0u64, 0u32);
    let (mut nested, mut nested_end) = (0u64, 0u32);
    let mut outermost = 0usize;
    for &(start, stop) in &spans {
        if start >= end {
            // An outermost function: nothing before it reaches this far.
            outermost += 1;
            covered += u64::from(stop - start);
            end = stop;
        } else if stop > nested_end {
            nested += u64::from(stop - start.max(nested_end));
            nested_end = stop;
        }
    }
    let mut sizes: Vec<u32> = spans.iter().map(|(a, b)| b - a).collect();
    sizes.sort_unstable();
    println!(
        "in functions {:>9.1}% of the source; {:.1}% in functions inside functions ({outermost} outermost, median body {} bytes)",
        covered as f64 * 100.0 / source_len.max(1) as f64,
        nested as f64 * 100.0 / source_len.max(1) as f64,
        sizes.get(sizes.len() / 2).copied().unwrap_or(0)
    );

    // Names and strings that nodes refer to: how many fit one byte per unit?
    let mut seen = vec![false; program.atoms().len()];
    let (mut total, mut ascii, mut latin1, mut bytes) = (0usize, 0usize, 0usize, 0usize);
    for node in program.nodes() {
        use NodeKind::*;
        let atom = match node.kind {
            Ident(a) | String(a) | Name(a) | PrivateName(a) | BindingIdent(a) => a,
            Member { property: a, .. } | PrivateMember { name: a, .. } => a,
            TemplateElement { raw, .. } => raw,
            _ => continue,
        };
        if std::mem::replace(&mut seen[atom.index() as usize], true) {
            continue;
        }
        let text = program.text(atom);
        total += 1;
        bytes += text.len();
        if text.is_ascii() {
            ascii += 1;
        } else if text.chars().all(|c| (c as u32) < 256) {
            latin1 += 1;
        }
    }
    println!(
        "names+strings {total:>8}  ({:.2}% ASCII, {:.2}% other Latin-1, {bytes} bytes of text)",
        ascii as f64 * 100.0 / total.max(1) as f64,
        latin1 as f64 * 100.0 / total.max(1) as f64,
    );

    let instructions = tenths / 10;
    println!(
        "bytecode    {:>10} instructions estimated, {} bytes at 4 each ({:.2} per source byte)",
        instructions,
        instructions * 4,
        (instructions * 4) as f64 / source_len.max(1) as f64
    );
}

fn main() {
    let mut path = None;
    let mut module = false;
    let mut stats = false;
    let mut options = DumpOptions::default();
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--module" => module = true,
            "--stats" => stats = true,
            "--no-spans" => options.spans = false,
            "--no-parens" => options.parens = false,
            "--canonical" => options = DumpOptions::canonical(),
            _ => path = Some(arg),
        }
    }
    let Some(path) = path else {
        eprintln!(
            "usage: dump <file.js> [--module] [--no-spans] [--no-parens] [--canonical] [--stats]"
        );
        std::process::exit(2);
    };
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("cannot read {path}: {e}");
            std::process::exit(2);
        }
    };
    let source = String::from_utf8_lossy(&bytes);
    let module = module || path.ends_with(".module.js") || path.ends_with(".mjs");
    let started = std::time::Instant::now();
    let result = if module {
        parse_module(&source)
    } else {
        parse_script(&source)
    };
    let elapsed = started.elapsed();
    match result {
        Ok(program) if stats => {
            let heap = program.heap_bytes();
            println!("source      {:>10} bytes", source.len());
            println!(
                "nodes       {:>10}  ({} bytes each)",
                program.node_count(),
                std::mem::size_of::<feather_js::Node>()
            );
            println!("functions   {:>10}", program.functions().len());
            println!("atoms       {:>10}", program.atoms().len());
            println!(
                "tree heap   {:>10} bytes  ({:.2} per source byte)",
                heap,
                heap as f64 / source.len().max(1) as f64
            );
            println!(
                "parse time  {:>10.2} ms  ({:.1} MB/s)",
                elapsed.as_secs_f64() * 1e3,
                source.len() as f64 / 1e6 / elapsed.as_secs_f64().max(1e-9)
            );
            shape_stats(&program, source.len());
        }
        Ok(program) => print!("{}", program.dump(options)),
        Err(errors) => {
            for error in errors {
                println!("{error}");
            }
            std::process::exit(1);
        }
    }
}
