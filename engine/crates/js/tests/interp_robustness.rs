//! The interpreter must come back from every program: with a value, an
//! exception or a termination. No panic, no stack overflow, no runaway
//! loop, and never an internal error (a stale reference, an instruction
//! the machine does not know, a frame that is not there).
//!
//! The programs: the inputs of the parser suites run as scripts, their
//! prefixes, a corpus of programs that do things cut at every character,
//! and the same corpus with pieces replaced, removed and moved.

// Only the file reading is used here.
#[allow(dead_code)]
#[path = "../harness/suite.rs"]
mod suite;

use feather_js::{Agent, Failure, Limits, NoHost, Termination};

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
        (self.next() % n.max(1) as u64) as usize
    }
}

#[derive(Default)]
struct Tally {
    runs: usize,
    completed: usize,
    threw: usize,
    syntax: usize,
    budget: usize,
    unsupported: usize,
    memory: usize,
}

/// Runs `source` as a script under tight limits. Panics, with the source,
/// if the engine reports an internal error.
fn exercise(source: &str, stress: bool, tally: &mut Tally) {
    let limits = Limits {
        budget: Some(20_000),
        heap_bytes: 24 << 20,
        max_string_length: 1 << 20,
        ..Limits::default()
    };
    let mut agent = Agent::new(limits);
    agent.set_gc_stress(stress);
    let mut host = NoHost;
    let mut cx = agent.cx(&mut host);
    let realm = cx.create_realm();
    tally.runs += 1;
    match cx.eval_script(source, realm) {
        Ok(value) => {
            // Showing the result runs `toString` and friends.
            let _ = cx.to_rust_string(value);
            tally.completed += 1;
        }
        Err(Failure::Thrown(value)) => {
            let (name, _) = cx.describe_exception(value);
            if name == "SyntaxError" {
                tally.syntax += 1;
            } else {
                tally.threw += 1;
            }
        }
        Err(Failure::Terminated(Termination::Budget | Termination::Stopped)) => tally.budget += 1,
        Err(Failure::Terminated(Termination::Unsupported(_))) => tally.unsupported += 1,
        Err(Failure::Terminated(Termination::OutOfMemory)) => tally.memory += 1,
        Err(Failure::Terminated(Termination::Internal(what))) => {
            panic!("internal error: {what}\n--- stress {stress}, source:\n{source}\n---");
        }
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

fn report(what: &str, tally: &Tally) {
    println!(
        "{what}: {} runs: {} completed, {} threw, {} syntax errors, {} out of budget, {} not supported yet, {} out of memory",
        tally.runs,
        tally.completed,
        tally.threw,
        tally.syntax,
        tally.budget,
        tally.unsupported,
        tally.memory
    );
}

#[test]
fn parser_suite_inputs_as_programs() {
    let mut tally = Tally::default();
    let sources = suite_sources();
    for (index, source) in sources.iter().enumerate() {
        exercise(source, false, &mut tally);
        if index % 8 == 0 {
            exercise(source, true, &mut tally);
        }
    }
    report("suite files", &tally);
    assert!(tally.runs > 5000);
    // Most of the valid files do run to the end or to an exception.
    assert!(tally.completed + tally.threw > 1500);
}

#[test]
fn prefixes_of_parser_suite_inputs() {
    let mut tally = Tally::default();
    for source in suite_sources() {
        let boundaries: Vec<usize> = source.char_indices().map(|(i, _)| i).collect();
        let step = boundaries.len().div_ceil(6).max(1);
        for &end in boundaries.iter().step_by(step).skip(1) {
            exercise(&source[..end], false, &mut tally);
        }
    }
    report("suite prefixes", &tally);
    assert!(tally.runs > 15_000);
}

/// Programs that exercise the machine: calls, closures, exceptions,
/// `with`, `eval`, accessors, `arguments`, destructuring, iteration,
/// the collector and the built-in functions.
const CORPUS: &[&str] = &[
    "var s = 0; for (var i = 0; i < 50; i++) { if (i % 3) continue; s += i; } s;",
    "function fib(n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); } fib(12);",
    "function mk() { var n = 0; return { inc: function () { return ++n; }, get n() { return n; } }; } var c = mk(); c.inc(); c.inc(); c.n;",
    "var o = { a: 1, b: { c: [1, 2, { d: 3 }] } }; JSON.stringify(o) + Object.keys(o).join();",
    "try { null.x; } catch (e) { var m = e.message; } finally { var done = true; } m + done;",
    "function f() { try { return g(); } finally { cleanup(); } } function g() { throw new RangeError('r'); } function cleanup() {} try { f(); } catch (e) { e.name; }",
    "var x = 1; function h() { var x = 2; return eval('var y = x * 2; y') + (0, eval)('x'); } h();",
    "with ({ p: 1, q: [2] }) { var r = p + q[0]; p = 5; } r;",
    "function a(x, y) { arguments[0] = y; arguments.length = 5; return x + arguments[4] + [].slice.call(arguments).length; } a(1, 2);",
    "var [p, q = 2, ...rest] = [1, , 3, 4]; var { length, 0: first } = 'abc'; [p, q, rest, length, first].join('|');",
    "var t = ''; for (var k in { a: 1, b: 2 }) t += k; for (var v of [1, 2, 3]) t += v; for (var ch of 'xy') t += ch; t;",
    "var acc = []; label: for (var i = 0; i < 4; i++) { switch (i) { case 1: continue label; case 3: break label; default: acc.push(i); } } acc.join();",
    "function F(v) { if (!new.target) return new F(v); this.v = v; } F.prototype.twice = function () { return this.v * 2; }; F(4).twice() + new F(1).twice();",
    "var b = function (a, b) { return this.k + a + b; }.bind({ k: 1 }, 2); b(3) + b.call(null, 4) + b.apply(null, [5]);",
    "var arr = [5, 1, 4]; arr.push(2); arr.unshift(9); arr.reverse(); arr.map(function (v, i) { return v * i; }).filter(Boolean).reduce(function (m, v) { return m + v; }, 0) + arr.indexOf(4) + arr.slice(1, 3).concat([7]).join('');",
    "var str = 'Hello, World'; str.toUpperCase() + str.slice(-5) + str.indexOf('o') + str.charCodeAt(1) + str.substring(3, 1) + str.trim().length + String.fromCharCode(72, 105);",
    "var n = 255; n.toString(2) + (1 / 3).toFixed(3) + parseInt('ff', 16) + Number('1e3') + (0.1 + 0.2 === 0.3) + Math.max(1, NaN) + Math.round(-0.5) + (5).toPrecision(3);",
    "var sym = Symbol('tag'); var bag = { [sym]: 1, regular: 2 }; Object.getOwnPropertySymbols(bag).length + String(sym) + (sym in bag) + typeof Symbol.iterator;",
    "var o1 = Object.create({ inherited: true }, { own: { value: 1, enumerable: true } }); Object.defineProperty(o1, 'hidden', { get: function () { return 7; } }); o1.hidden + Object.keys(o1).length + ('inherited' in o1) + Object.getOwnPropertyNames(o1).length;",
    "'use strict'; var frozen = Object.freeze([1, 2]); var caught = []; try { frozen.push(3); } catch (e) { caught.push(e.name); } try { undeclared = 1; } catch (e) { caught.push(e.name); } try { delete Object.prototype; } catch (e) { caught.push(e.name); } caught.join();",
    "var i = 0, log = ''; do { log += i; if (i == 2) break; } while (++i < 10); while (i-- > 0) log += i; log;",
    "var a = 1; { let a = 2; { const a = 3; var seen = a; } seen += a; } try { tdz; let tdz; } catch (e) { seen += e.name; } seen + a;",
    "var fns = []; for (let j = 0; j < 3; j++) fns.push(() => j * j); fns.map(f => f()).join() + ((a, b = a + 1, ...c) => a + b + c.length)(1, undefined, 3, 4);",
    "var o2 = { v: 1, valueOf() { return this.v++; }, toString() { return 'S'; } }; o2 + o2 + `${o2}` + (o2 > 2) + [o2] + (o2 == 4);",
    "var keep = []; for (var g = 0; g < 200; g++) { keep.push({ g: g, s: 'k' + g, a: [g] }); var junk = [keep.length, 'j' + g, {}]; } keep[199].s + keep.length;",
    "var e1 = new TypeError('bad', { cause: 'why' }); var e2 = Error('plain'); [e1 instanceof Error, e1.cause, String(e2), e1.name, Object.prototype.toString.call(e1)].join();",
    "var counter = { n: 0, get next() { return ++this.n; }, set next(v) { this.n = v; } }; counter.next; counter.next = 10; counter.next += 5; counter.n;",
    "var x1 = null, y1; x1 ??= 3; y1 ||= x1; x1 &&= y1 + 1; var deep = { a: { b: null } }; '' + x1 + y1 + deep?.a?.b?.c + deep.z?.[0] + deep.a.b?.();",
    "function sw(v) { switch (typeof v) { case 'number': return v ** 2; case 'string': return v + v; case 'object': if (v === null) return 'null'; default: return typeof v; } } [sw(3), sw('a'), sw(null), sw(), sw({})].join();",
    "var big = []; big[5] = 1; big.length = 3; big[70000] = 'far'; delete big[70000]; var holes = [, 1, , 2]; holes.forEach(function (v, i) { big.push(i); }); big.length + ':' + big.slice(-2).join();",
    "var args = (function () { return arguments; })(1, 2, 3); var mapped = (function (a) { a = 9; return arguments[0]; })(1); Object.prototype.toString.call(args) + args.length + mapped + typeof args.callee;",
    "var r1 = Reflect.ownKeys({ b: 1, 2: 0, a: 1, 1: 0 }).join() + Reflect.has([], 'length') + Reflect.apply(Math.min, null, [3, 1]) + Object.entries({ k: 'v' }) + Object.assign({}, { z: 1 }, null, 'ab').z;",
    "var chain = {}; var cur = chain; for (var d = 0; d < 100; d++) { cur.next = { d: d }; cur = cur.next; } var count = 0; for (cur = chain; cur.next; cur = cur.next) count++; count + JSON.stringify(chain).length;",
    "var thrown = []; [function () { undefinedFn(); }, function () { (void 0).p; }, function () { new (function () {}.bind())(); return 1(); }, function () { 'x'.repeatNot(); }, function () { [].length = -1; }, function () { throw { custom: 1 }; }].forEach(function (f) { try { f(); } catch (e) { thrown.push(e && e.name); } }); thrown.join();",
    "var F2 = new Function('a', 'b', 'return a + b + this.c'); var holder = { c: 3, F2: F2 }; holder.F2(1, 2) + F2.length + (function () { return typeof this; }).call(5) + (function () { 'use strict'; return typeof this; }).call(5);",
    "var text = ''; for (var u = 0; u < 300; u++) text += String.fromCharCode(65 + u % 26); var rev = ''; for (var w = text.length - 1; w >= 0; w -= 7) rev += text[w]; text.length + rev + text.lastIndexOf('Z') + (text < rev) + text.concat('!', 1).slice(-3);",
    "var ob = { a: 1 }; Object.defineProperty(ob, 'b', { value: 2, writable: false, enumerable: false, configurable: false }); Object.seal(ob); delete ob.a; ob.b = 5; ob.c = 1; JSON.stringify(Object.getOwnPropertyDescriptor(ob, 'b')) + Object.isSealed(ob) + Object.isFrozen(ob) + ob.a + ob.b + ob.c;",
    "function outer() { var v = 'o'; function inner() { return v + typeof hoisted + typeof later; var later; } return inner() + hoisted(); function hoisted() { return 'h'; } } if (true) { function blockLevel() { return 'b'; } } outer() + blockLevel();",
];

#[test]
fn every_prefix_of_the_corpus() {
    let mut tally = Tally::default();
    for (index, source) in CORPUS.iter().enumerate() {
        for (end, _) in source.char_indices().skip(1) {
            exercise(&source[..end], false, &mut tally);
        }
        exercise(source, index % 2 == 0, &mut tally);
    }
    report("corpus prefixes", &tally);
    assert!(tally.runs > 5000);
    assert!(tally.completed > 500);
}

/// Pieces that turn one program into another that still often parses.
const FRAGMENTS: &[&str] = &[
    "0",
    "1",
    "-1",
    "''",
    "null",
    "undefined",
    "this",
    "arguments",
    "x",
    "o",
    "f",
    "[]",
    "{}",
    "()",
    ";",
    ",",
    ".",
    "(",
    ")",
    "[",
    "]",
    "{",
    "}",
    "=",
    "==",
    "+",
    "-",
    "!",
    "?.",
    "...",
    "=>",
    "new ",
    "delete ",
    "typeof ",
    "void ",
    "return ",
    "throw ",
    "var ",
    "let ",
    "const ",
    "function ",
    "eval(",
    "with (",
    "for (;;)",
    "while (1)",
    "break;",
    "continue;",
    "try {",
    "} catch (e) {",
    "} finally {",
    "in ",
    "of ",
    "instanceof ",
    "get ",
    "set ",
    "'use strict';",
    "__proto__",
    "prototype",
    "constructor",
    "length",
    "valueOf",
    "toString",
    "Symbol.iterator",
    "Object",
    "Array",
    "Function",
    "Infinity",
    "NaN",
    "1e400",
    "4294967295",
    "9007199254740993",
    "`${",
    "\n",
    " ",
    "/",
    "*",
    "%",
    "**",
    "<<",
    ">>>",
    "&&",
    "||",
    "??",
    "++",
    "--",
    "+=",
    "??=",
    ":",
    "?",
    "class ",
    "super",
    "yield ",
    "await ",
    "async ",
    "#p",
    "/re/g",
    "1n",
];

fn mutate(source: &str, rng: &mut Rng) -> String {
    let boundaries: Vec<usize> = source
        .char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(source.len()))
        .collect();
    let at = |rng: &mut Rng| boundaries[rng.below(boundaries.len())];
    let (mut start, mut end) = (at(rng), at(rng));
    if start > end {
        std::mem::swap(&mut start, &mut end);
    }
    // Mostly small edits.
    if end - start > 12 && rng.below(4) != 0 {
        end = boundaries
            .iter()
            .copied()
            .find(|&b| b >= start + rng.below(4))
            .unwrap_or(end);
    }
    let fragment = FRAGMENTS[rng.below(FRAGMENTS.len())];
    let mut out = String::with_capacity(source.len() + 16);
    match rng.below(5) {
        // Replace a piece.
        0 | 1 => {
            out.push_str(&source[..start]);
            out.push_str(fragment);
            out.push_str(&source[end..]);
        }
        // Remove a piece.
        2 => {
            out.push_str(&source[..start]);
            out.push_str(&source[end..]);
        }
        // Insert.
        3 => {
            out.push_str(&source[..start]);
            out.push_str(fragment);
            out.push_str(&source[start..]);
        }
        // Repeat a piece somewhere else.
        _ => {
            let to = at(rng);
            out.push_str(&source[..to]);
            out.push_str(&source[start..end]);
            out.push_str(&source[to..]);
        }
    }
    out
}

#[test]
fn mutated_programs() {
    let mut tally = Tally::default();
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for round in 0..500 {
        for source in CORPUS {
            let mut program = mutate(source, &mut rng);
            // Sometimes several edits on top of each other.
            for _ in 0..rng.below(3) {
                program = mutate(&program, &mut rng);
            }
            exercise(&program, round % 16 == 0, &mut tally);
        }
    }
    report("mutated corpus", &tally);
    assert!(tally.runs > 15_000);
    // The edits leave many programs that still run.
    assert!(tally.completed + tally.threw > 2000);
}

#[test]
fn spliced_parser_suite_inputs() {
    let sources = suite_sources();
    let mut tally = Tally::default();
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    for (index, source) in sources.iter().enumerate() {
        if index % 3 != 0 {
            continue;
        }
        let other = &sources[rng.below(sources.len())];
        let cut = |text: &str, rng: &mut Rng| {
            let boundaries: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
            if boundaries.is_empty() {
                0
            } else {
                boundaries[rng.below(boundaries.len())]
            }
        };
        let (a, b) = (cut(source, &mut rng), cut(other, &mut rng));
        let spliced = format!("{}{}", &source[..a], &other[b..]);
        exercise(&spliced, false, &mut tally);
        exercise(&mutate(source, &mut rng), false, &mut tally);
    }
    report("spliced suite files", &tally);
    assert!(tally.runs > 3000);
}
