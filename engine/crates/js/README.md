# feather-js

The JavaScript front end of the Feather engine: lexer, parser and early errors, written from ECMA-262 (current edition, clauses 12 to 16 and Annex B). It turns source text into a compact syntax tree for the interpreter that comes next. `std` plus the data-only `unicode-id-start` crate; `#![forbid(unsafe_code)]`.

The interpreter is not written yet. Its design, the measurements behind it and the staged plan are in [`DESIGN.md`](DESIGN.md); the test262 runner it will be scored by is here and runs the parse phase today.

```rust
let program = feather_js::parse_script("let answer = 6 * 7;")?;
print!("{}", program.debug_tree());
```

## Scores

### test262 (parse phase)

Measured on `engine/conformance/test262` (commit `4db99ac4`, 53,801 tests). Until there is an interpreter the runner's engine only parses: a test with `negative: phase: parse` must be rejected, every other test must parse, in each mode the test applies to (sloppy and strict, or module, or raw), and every harness file must parse.

```text
cd engine
node conformance/fetch.mjs test262
cargo run -p feather-js --release --example test262 --target-dir target/js
```

```text
test262 at 4db99ac4dc89, engine parse-only (through the parse phase), 0.9 s
harness files that parse  43/43

tests       53534/53801   99.50%   (a test passes when all of its runs pass)
runs       102933/103360  99.59%   (sloppy and strict counted separately)
skipped         0
crashes         0

by top-level folder
  annexB                                         1086/1086   100.00%
  built-ins                                     23885/23885  100.00%
  harness                                         117/117    100.00%
  intl402                                        3394/3394   100.00%
  language                                      23569/23832   98.90%
  staging                                        1483/1487    99.73%

weakest directories
  staging/source-phase-imports                      0/2        0.00%
  language/import                                  41/129     31.78%
  staging/decorators                                5/7       71.43%
  language/expressions                          10994/11156   98.55%
  language/statements                            9386/9399    99.86%
```

Every other directory is at 100%. The 267 failing tests are syntax of three proposals that are below stage 4 in the suite's `features.txt` and are not implemented: `import defer` with `import.defer()` (151 tests), source-phase imports, `import source` with `import.source()` (92), and decorators (24).

The runner prints the score per directory, lists failures grouped by `features` tag, and writes `target/js/test262/parse-only.json` (machine-readable) and `parse-only.status.txt` (one `pass|fail|skip <test>` line each).

```text
cargo run -p feather-js --release --example test262 --target-dir target/js -- [options] [path ...]

  path ...                 only tests whose path under test/ starts with one of these
  --grep <text>            only tests whose path contains the text
  --feature <name>         only tests tagged with the feature (repeatable)
  --skip-feature <name>    leave out tests tagged with the feature (repeatable)
  --show <n|all|none>      failures listed per feature (default 5)
  --compare <status file>  list regressions and progressions against an earlier run; exit 1 on a regression
  --out <file>             where the JSON goes
  --suite <dir>            a test262 checkout elsewhere
  --threads <n>
```

`cargo test` runs the runner's own tests and a slice of the suite (`tests/test262.rs`; skipped with a message when the suite is not on disk). The whole suite as a test: `cargo test -p feather-js --release --target-dir target/js --test test262 -- --ignored`.

How the runner works (`harness/test262/`):

- `meta.rs` reads the front matter with its own reader for the YAML subset the suite uses (block and flow sequences and mappings, plain and quoted scalars, `|` and `>` block scalars, comments). It never fails: what it cannot read is recorded as a problem of that file. All 53,801 files read without one.
- `runner.rs` knows the rules of `INTERPRETING.md`: two runs per test (as is, and with `"use strict";` in front) unless `onlyStrict`, `noStrict`, `module` or `raw` says otherwise; `assert.js`, `sta.js`, `doneprintHandle.js` for `async` tests, then the `includes`; `_FIXTURE` files are not tests; the three negative phases; the `Test262:AsyncTestComplete` protocol. It runs tests on all cores and counts a panic of the engine as a crash.
- `engine.rs` is the interface the interpreter will implement: `trait Engine { name, last_phase, unsupported_features, run(&Scenario, &mut dyn Host) -> Outcome }`. `ParseOnly` is the one implementation today. A negative test for a phase the engine does not reach passes when the engine got that far without an error, so the same runner serves the parser now and the interpreter later.
- **Line endings.** `conformance/fetch.mjs` clones with git's defaults, and on Windows `core.autocrlf` rewrites the suite's LF as CR LF. The suite has tests that depend on the exact line terminators, so the runner detects this and converts back (all files but the 11 that are CR LF in the repository itself), and says so in its first lines. Cloning with `core.autocrlf=false` would make that unnecessary.

### test262-parser-tests

Measured on `engine/conformance/test262-parser-tests`:

```text
cd engine
cargo run -p feather-js --release --example conformance --target-dir target/js
```

```text
pass                   1983/1983 100.00%   target 99%
pass-explicit          1983/1983 100.00%   target 99%
fail                    720/729   98.77%   target 97%
early                   663/668   99.25%   target 85%
pass == pass-explicit  1947/1983  98.18%
```

The harness lists every failing file with its reason and exits with status 1 if a target is missed or a file fails that is not on the list below. `cargo test -p feather-js --target-dir target/js` runs the same check (`tests/conformance.rs`) and fails on any change in the set of failing files.

### The 14 files that "fail": valid in the current language

The suite was frozen around ES2017. Each of these is in `fail/` or `early/` but is a valid program in the current edition for a web-browser host, so the parser accepts it. The JavaScript engine in Node 24 accepts 13 of them as well; the exception is the Unicode one, where its tables are older. Each is a small change to flip if the project prefers the suite's verdict.

| Cause | Spec | Files |
| --- | --- | --- |
| `'\8'` and `'\9'` in sloppy strings | 12.9.4 NonOctalDecimalEscapeSequence (ES2021) | `fail/0d5e450f1da8a92a`, `fail/748656edbfb2d0bb`, `fail/79f882da06f88c9f`, `fail/92b6af54adef3624` |
| Class fields: `(class {a})`, `(class {a=0})` | 15.7 (ES2022) | `fail/98204d734f8c72b3`, `fail/ef81b93cf9bdb4ec` |
| `var 𫠞_ = 12;` (U+2B81E) | the code point is ID_Start in the tables of `unicode-id-start` 1.5 (Unicode 18); it was unassigned when the test was written | `fail/c060a3014ad24dfd` |
| `for (var x = 1 in [1,2,3]) 0` in sloppy code | Annex B.3.5 | `fail/e3fbcf63d7e43ead` |
| `func() = 4` in sloppy code: a runtime ReferenceError, not an early error | Annex B.3.9 | `fail/a8beb1480f385441` |
| `try {} catch (a) { for (var a of 1); }` | 14.15.1 with Annex B.3.4: only pattern parameters clash | `early/0f5f47108da5c34e` |
| Duplicate function declarations in a sloppy block | 14.2.1 with Annex B.3.2 | `early/12a74c60f52a60de`, `early/1aff49273f3e3a98`, `early/be7329119eaa3d47`, `early/ec31fa5e521c5df4` |

### `pass == pass-explicit`: 36 pairs differ in the suite itself

The stretch check compares the trees of `pass/X` and `pass-explicit/X` with spans, parentheses and notation ignored (`DumpOptions::canonical()`: numeric and string keys by property name, sequences flattened). 1947 pairs are equal. In the other 36 the two files are different programs, because the two folders were not regenerated together: a literal `1` became `0` or literals were renumbered (17 files), identifiers were renamed (10), both (1), `a((1, 2, 3))` became a call with two arguments (2), `(' ')` became a directive (2), the key `'0x20'` became `0` (2), the key `'1e2000'` became `Infinity` (1), `09.5` became `9` (1). `harness/suite.rs` names each file; none is a parser fault.

## What is implemented

**Lexer.** All punctuators and keywords; Unicode identifiers and `\u` escapes (escaped reserved words are told apart from plain ones); numeric literals with separators, binary, octal, hex, BigInt, legacy octal and `08`-style decimals in sloppy code, with exact rounding of long literals; string literals with every escape, line continuations and lone surrogates (kept, as WTF-8); template literals with cooked and raw values, CR LF normalisation and invalid escapes left for tagged templates; regular expression literals; hashbang; HTML-like comments in scripts (`<!--`, and `-->` at the start of a line); automatic semicolon insertion. `/` is scanned as division or as the start of a regular expression on the parser's request, and `}` as a template continuation likewise.

**Regular expressions.** Flags `dgimsuvy` (duplicates, unknown flags, `u` with `v`), and the pattern grammar in all three modes: the Annex B.1.2 grammar without flags, the strict `u` grammar, and `v` with nested classes, `&&`, `--` and `\q{}`. Named groups (duplicates only in different alternatives), `\k` references, backreference counts, quantifier bounds, class ranges, modifiers `(?ims-ims:)`, lookbehind. Property escapes `\p{...}` and `\P{...}` are checked against the names and aliases the specification allows (tables 65 to 67 with the General_Category and Script values of Unicode 18.0.0; `src/property_names.rs`, generated by `tools/property_names.py` from `PropertyValueAliases.txt`), including the properties of strings, which are valid only with `v` and never negated. The validator keeps its own stack, so patterns nest to any depth. The code points behind the names are the matcher's business and are not here.

**Parser.** Scripts and modules, strict and sloppy. Destructuring through cover grammars (object and array literals reinterpreted in place as assignment targets or arrow parameters); classes with fields, private names, accessors, static blocks; generators, async functions, async generators, async arrows; `for-in`, `for-of`, `for await`; optional chaining; `??`, `**`, logical assignment; `new.target`, `import.meta`, `import()` with options; import attributes (`with { type: 'json' }`), string export names, `export * as ns`; top-level await; labels; `#x in obj`; `using` and `await using` declarations (explicit resource management), in blocks, function bodies, modules and `for` heads.

**Early errors.** Duplicate lexical declarations and clashes with `var`, parameters, catch parameters and imports; invalid assignment and update targets; `break`, `continue` and label rules; `return`, `await`, `yield`, `super`, `new.target` and `arguments` by context (functions, arrows, parameters, class field initialisers, static blocks, modules); strict mode restrictions (`eval`/`arguments` as targets, reserved words, `with`, `delete x`, legacy octal, duplicate parameters, `"use strict"` with non-simple parameters, retroactively for directives that follow an octal escape); duplicate `__proto__`; duplicate constructors, invalid `constructor`/`prototype` members; undeclared and duplicate private names; duplicate exports, exports of undeclared bindings, ill-formed export names; duplicate import attribute keys; `??` mixed with `||`/`&&`; unary operand of `**`; `let` in lexical declarations; `async of`, `let [` and friends in `for` heads; `using` at the top level of a script, directly in a `case` clause, in a `for-in` head, without an initialiser or with a pattern.

**Annex B**, as for a web-browser host: B.1.1 HTML-like comments, legacy octal literals and escapes, B.3.1 labelled functions, B.3.2 duplicate function declarations in sloppy blocks, B.3.3 function declarations as `if` bodies, B.3.4 `var` redeclaring a catch parameter, B.3.5 initialisers in `for-in` heads, B.3.9 call expressions as assignment targets.

### Not implemented

- Decorators and `accessor`, `import defer` and `import.defer()`, `import source` and `import.source()`, `export defer`. All are proposals below stage 4 in test262's `features.txt`; all are rejected as syntax errors. They are the 267 failures in the test262 score above.
- Error recovery: the parser stops at the first error, so the `Vec<SyntaxError>` always holds one.

## Checked against a second engine

`harness/differential.mjs` feeds the same inputs to this parser and to the engine inside Node (`vm.Script`, `vm.SourceTextModule`) and reports where the verdicts differ. It is a development aid, not part of `cargo test`. Results with Node v24.15.0:

| Run | Cases | Accepted only here | Rejected only here |
| --- | --- | --- | --- |
| `prefix`: every prefix of every suite file | 101,006 | 6 | 0 |
| `mutate 8`: token mutations of suite files, both goals, strict and sloppy | 52,075 | 5 | 5 |
| `regex 90000`: random regular expression literals | 78,651 | 0 | 0 |
| `corpus <npm's node_modules>`: 979 real files, each as script and as module | 1,958 | 0 | 0 |

Every difference falls into one of three classes:

1. Call expressions as assignment targets in *strict* code (`'use strict'; f() = 1`): an early error by the specification and here; that engine defers it to run time in strict code too.
2. `<!--` in module code: the specification tokenises it as `<`, `!`, `--` there, and so does this parser; that engine reports an error on purpose.
3. U+2B81E, an identifier character in newer Unicode tables than that engine's.

The 1,193 accept/reject expectations of `tests/syntax.rs` for syntax newer than the parser suite were cross-checked the same way; 4 differ, all in class 1. The 193 added since (`using`, labels named `arguments`, property names) were checked one process per case, because three of them abort that engine; 6 more differ: it accepts `us\u0069ng` as the keyword (2 cases; keywords cannot be written with escapes, 12.7.1), and it rejects a label named `arguments` in class static blocks and field initialisers (4 cases; the rule there is about references to `arguments`, and test262 has such labels as valid).

```text
cargo build -p feather-js --release --example verdict --target-dir target/js
node crates/js/harness/differential.mjs prefix
```

## API

```rust
pub fn parse_script(source: &str) -> Result<Program, Vec<SyntaxError>>;
pub fn parse_module(source: &str) -> Result<Program, Vec<SyntaxError>>;
pub fn parse(source: &str, kind: SourceKind) -> Result<Program, Vec<SyntaxError>>;

pub struct SyntaxError { pub span: Span, pub message: String }   // Display, Error
pub const MAX_NESTING_DEPTH: u32 = 2500;
pub const MAX_SOURCE_BYTES: usize;                               // about 1 GiB
pub fn number_to_string(value: f64) -> String;                   // Number::toString, for numeric keys
```

`Program` owns the tree: `root`, `kind`, `strict`, `body()`, `node(id)`, `kind(id)`, `span(id)`, `list(list)`, `function(id)`, `functions()`, `atoms()`, `text(atom)`, `nodes()`, `node_count()`, `heap_bytes()`, and the printer `dump(DumpOptions)` / `debug_tree()`.

```text
cargo run -p feather-js --example dump --target-dir target/js -- file.js [--module] [--no-spans] [--canonical]
cargo run -p feather-js --release --example dump --target-dir target/js -- file.js --stats
```

## The tree

`size_of::<Node>()` is **24 bytes**: an 8-byte `Span` (two `u32` byte offsets) and a 16-byte `NodeKind`. Both sizes are asserted at compile time in `src/ast.rs`.

- Nodes live in one `Vec<Node>`; a `NodeId` is a non-zero `u32` index (slot 0 is reserved), so `Option<NodeId>` is 4 bytes.
- Child lists are ranges (`NodeList { start, len }`) of one shared `Vec<NodeId>`.
- Identifiers, strings, numeric-literal text of BigInts and regular expression sources are `Atom`s (non-zero `u32`) in one `Interner`: a single byte buffer and an offset table. No `String` per name, no `Box` per node, no reference counts.
- Functions are records in a side table (`FunctionData`: name, parameters, body, flags), referenced by `FuncId`, so the common node stays small.

On 863 files of npm's own JavaScript bundled into one 5.32 MB script: 633,216 nodes, 17.5 MB of heap for the whole tree (3.3 bytes per source byte), parsed in 44 ms by a release build on the development machine.

## Notes for the interpreter writer

- **Walk left spines in a loop.** Operator, member and call chains are parsed iteratively and give left-deep trees of any height: `a + b + c + ...` with 200,000 terms is a `Binary` chain 200,000 deep through `left`. The same holds for `Logical.left`, `Member`/`Index`/`PrivateMember.object`, `Call.callee` and `TaggedTemplate.tag`. Everything else nests at most `MAX_NESTING_DEPTH` deep (see below). The printer in `src/debug.rs` shows an explicit-stack walk.
- **No scope information is exported.** The parser tracks declarations only to report early errors and then drops them. Resolving bindings, hoisting, TDZ and the Annex B.3.3 function hoisting semantics are the compiler's job. `FunctionFlags` carries what the parser learns cheaply: `STRICT`, `SIMPLE_PARAMS`, `USES_ARGUMENTS` and `USES_THIS` (the latter also for `super` and `new.target`; both are set on arrows on the way out and on the nearest ordinary function), `DIRECT_EVAL` (set on every enclosing function), plus the kind bits (`ASYNC`, `GENERATOR`, `ARROW`, `EXPRESSION_BODY`, `METHOD`, `GETTER`, `SETTER`, `CLASS_CONSTRUCTOR`, `DERIVED_CONSTRUCTOR`). `Program::strict` is the strictness of the top level.
- **`Paren` nodes are kept.** They matter for semantics: `(a?.b).c` ends the optional chain, `(f) = function () {}` does not name the function, `(' ')` is not a directive. Skip them where they do not matter.
- **Optional chains.** `OptionalChain { expr }` wraps the whole chain; inside it, `optional: true` on a `Member`, `Index`, `PrivateMember` or `Call` marks each `?.`. A nullish base jumps to the end of the enclosing `OptionalChain`.
- **Call expressions as targets (Annex B.3.9).** In sloppy code `f() = 1`, `f()++`, `for (f() in o)` parse: the target of the `Assign`, `Update`, `ForIn` or `ForOf` is a `Call`, possibly inside `Paren`. Evaluate the call, then throw a ReferenceError.
- **`if (x) function f() {}` (Annex B.3.3)** is wrapped in a synthetic `Block` with the function's span, as the specification prescribes.
- **Patterns.** Declarations and parameters use `BindingIdent`, `ArrayPattern`, `ObjectPattern`, `WithDefault`, `Rest`, `Elision`. Assignment targets use the same pattern nodes with `Ident`, `Member`, `Index` and `PrivateMember` as leaves. A `Property` of an `ObjectPattern` has the key and the target (wrapped in `WithDefault` if it has a default); shorthand properties repeat the name as `Name` key and identifier value.
- **Property keys.** `Name(atom)` for identifier names, `String(atom)`, `Number(f64)` (convert with `number_to_string`), `BigInt(atom)`, `PrivateName(atom)` in classes, or any expression when `computed` is set. A non-computed, non-shorthand `__proto__: v` in an object literal sets the prototype; the parser only rejects duplicates.
- **Atoms are WTF-8.** String literals may hold lone surrogates. `Interner::to_utf16` gives the exact code units, `as_str` returns `None` for such atoms, `Program::text` substitutes U+FFFD. Well-known names are constants in `atoms::*`. A `BigInt` atom is the literal's text without separators and without the `n` (`0x1F`, `1000`).
- **Templates.** `Template.parts` alternates `TemplateElement`, expression, `TemplateElement`, ...; it starts and ends with an element. `cooked` is `None` for an invalid escape, which the parser allows only in tagged templates.
- **Statements.** `VarDecl.kind` is `Var`, `Let`, `Const`, `Using` or `AwaitUsing`; the last two always have plain names and initialisers. `For { head, body }` with `ForHead { init, test, update }`; the `left` of `ForIn`/`ForOf` is a `VarDecl` with one `Declarator` or an assignment target; `ExprStmt.directive` marks directive prologue entries; `FunctionBody` and `StaticBlock` hold statement lists; `Catch.param` is `None` for `catch {}`.
- **Modules.** `ImportDecl { specifiers, request }` with `ModuleRequest { source, attributes }`; `ExportNamed`, `ExportSpecifier`, `ExportAll`, `ExportDecl`, `ExportDefault`. A default-exported anonymous function or class has no name.
- **Flags that only mattered for parsing.** `Array.spread_comma` and `Object.spread_comma` record a comma after a spread element; ignore them.
- **Unreachable nodes.** Cover grammars are resolved by rewriting nodes in place, and a few arena slots end up unreferenced. Walk from `root`; do not treat `nodes()` as the program.
- **Regular expressions** are validated but not compiled: `RegExp { pattern, flags }` holds the source between the slashes.

## Limits, stack use, robustness

- **Nesting.** `MAX_NESTING_DEPTH` is 2,500, counted in recursive productions entered (statement, assignment expression, unary expression, left-hand-side expression, binding pattern). A level of parentheses or array literal costs three, a block, an `else if` or a `?:` alternate costs one. That is about 830 nested parentheses or 2,500 nested blocks; anything deeper is the error `Program is nested too deeply`. 10,000 or 100,000 nested parentheses or blocks return that error, as do about 60 other nested shapes (`tests/robustness.rs`).
- **Stack.** The parser is recursive descent. It first runs on the caller's stack with a budget of 160 KiB, measured from the address of a local variable (safe code). Past that it starts over on a thread of its own with a 32 MiB stack, where the depth limit decides. The caller therefore needs about 256 KiB of free stack, whatever the input. Measured worst case per depth unit: 2,544 bytes unoptimised, 1,024 bytes optimised, so the limit needs 6.1 MiB and 2.4 MiB (`cargo run -p feather-js --example nesting --target-dir target/js` prints the table for the current build). If the thread cannot be started the result is the nesting error.
- **Size.** Sources over `MAX_SOURCE_BYTES` (about 1 GiB) are refused, so every offset and id fits `u32`.
- **No panics.** `tests/robustness.rs` parses, as script and as module, every prefix of every suite file (a spread of 400 prefixes for the few files longer than that; 162,622 inputs), suffixes, splices and single-character edits of them, 60,000 pseudo-random strings of tokens and of arbitrary code points, long runs of one character, and chains of 200,000 operators, members, calls and template substitutions, and prints each resulting tree.

## Layout

| Path | Lines | Holds |
| --- | --- | --- |
| `src/lexer.rs`, `src/token.rs` | 1,627 | tokens, literals, comments |
| `src/regexp.rs`, `src/property_names.rs` | 1,660 | pattern validation; the property names (generated) |
| `src/parser/` | 4,819 | `mod` (driver, limits), `expr`, `stmt`, `pattern`, `class`, `module`, `scope` (declarations, labels, private names) |
| `src/ast.rs`, `src/atom.rs` | 1,220 | the tree, the string table |
| `src/debug.rs`, `src/lib.rs` | 990 | printer, public entry points |
| `tests/` | 2,909 | parser suite, newer syntax, robustness, the test262 runner and a slice of the suite |
| `harness/test262/` | 2,143 | the test262 runner: front matter, modes and verdicts, report, the `Engine` trait |
| `harness/suite.rs`, `harness/differential.mjs` | 522 | runner of the parser suite; differential script |
| `examples/` | 789 | `test262`, `conformance`, `dump`, `nesting`, `verdict` |
| `examples/exec_spike.rs`, `examples/gc_spike.rs`, `harness/spike/` | 1,867 | the experiments of `DESIGN.md`: three throwaway interpreters and a mark-and-sweep heap. `exec_spike.rs` has the crate's only `unsafe` code, two unchecked register accesses that measure what bounds checks cost; it is an example, and the library forbids `unsafe` |
| `tools/` | 355 | Python scripts: generator of `property_names.rs`, the stage counts of `DESIGN.md`, the npm bundle for `dump --stats` |
