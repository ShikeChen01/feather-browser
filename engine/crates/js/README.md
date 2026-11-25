# feather-js

The JavaScript engine of the Feather engine, written from ECMA-262 (current edition): a lexer, parser and early errors (clauses 12 to 16 and Annex B) that turn source text into a compact syntax tree, and an interpreter that compiles the tree to register bytecode and runs it on a garbage-collected heap. `std` plus the data-only `unicode-id-start` crate; `#![forbid(unsafe_code)]`.

The interpreter is at stage 1a of the plan in [`DESIGN.md`](DESIGN.md): the core language, the collector, the limits, the interface built-in functions are written against, and the part of the library the test262 harness needs. It passes 20,056 of the 53,801 tests of test262 (37.28%), 6,675 of the 7,341 stage 1a tests, with no crash. Classes, generators, async functions, modules, regular expressions and BigInt come in later stages and stop a script with a "not supported yet" error until then.

```rust
let program = feather_js::parse_script("let answer = 6 * 7;")?;
print!("{}", program.debug_tree());
```

## The interpreter (stage 1a)

`src/compile/` turns the tree into register bytecode, `src/vm/` runs it, `src/heap/` holds the objects, strings, shapes and the collector, `src/builtins/` is the part of the library the test262 harness needs. All of it is safe Rust (`#![forbid(unsafe_code)]`), `std` only.

```rust
use feather_js::{Agent, Failure, Limits, NoHost};

let mut agent = Agent::new(Limits::default());
let mut host = NoHost;
let mut cx = agent.cx(&mut host);
let realm = cx.create_realm();
match cx.eval_script("[1, 2, 3].map(function (x) { return x * 2; }).join('-')", realm) {
    Ok(value) => println!("{}", cx.to_rust_string(value).unwrap_or_default()),       // 2-4-6
    Err(Failure::Thrown(value)) => println!("uncaught {:?}", cx.describe_exception(value)),
    Err(Failure::Terminated(why)) => println!("stopped: {why}"),                     // a limit
}
```

```text
cargo run -p feather-js --release --example js --target-dir target/js -- [--dump] [--stress] [--stats] [--budget <n>] <file.js | -e code> ...
cargo run -p feather-js --release --example bench --target-dir target/js
```

`js` runs files and snippets in one realm (`print` is defined; `--dump` prints the bytecode instead). `bench` times the four loops of `DESIGN.md` and prints what a realm costs.

### test262 (through the runtime phase)

```text
cd engine
cargo run -p feather-js --release --example test262 --target-dir target/js -- --engine interp [path ...]
cargo run -p feather-js --release --example test262 --target-dir target/js -- --engine interp-stress language annexB/language harness
python -I crates/js/tools/score.py conformance/test262 target/js/test262/interp.status.txt
python -I crates/js/tools/failures.py target/js/test262/interp.json [--stage1a] [--dir <prefix>] [--list <text>]
```

`--engine interp` runs every test to completion in a fresh agent and realm: the harness files, then the test, with `print` and `$262` (`createRealm`, `evalScript`, `gc`, `global`, `detachArrayBuffer` as a stub; no `agent`). Results go to `target/js/test262/interp.json` and `interp.status.txt`; `--compare <status file>` lists what changed. `interp-stress` is the same with a collection at every allocation. Each run has a deadline (looked at with the budget, at loops and calls) and a heap cap; running out is a failure, never a hang, and a panic would be counted as a crash. `score.py` adds the per-stage view (the stage of each test comes from `tools/stages.py`), `failures.py` groups failures by reason.

```text
test262 at 4db99ac4dc89, engine interp (through the runtime phase), 11.5 s
harness files that parse  43/43

tests       20056/53801   37.28%   (a test passes when all of its runs pass)
runs        37209/103360  36.00%   (sloppy and strict counted separately)
skipped         0
crashes         0

by top-level folder
  annexB                                          830/1086    76.43%
  built-ins                                      7742/23885   32.41%
  harness                                          84/117     71.79%
  intl402                                           5/3394     0.15%
  language                                      10841/23832   45.49%
  staging                                         554/1487    37.26%
```

The stage 1a tests (the 7,341 tests of `language/`, `annexB/language` and `harness/` that the plan counts as needing only the core):

```text
  language/expressions                      2800/2992   93.58%
  language/statements                       1306/1577   82.82%
  annexB/language                            811/811   100.00%
  language/eval-code                         191/288    66.32%
  language/literals                          236/237    99.58%
  language/function-code                     211/217    97.24%
  language/identifiers                       208/208   100.00%
  language/arguments-object                  106/126    84.13%
  language/types                             110/110   100.00%
  language/asi                               102/102   100.00%
  language/block-scope                        94/94    100.00%
  harness                                     69/70     98.57%
  language/white-space                        42/67     62.69%
  language/directive-prologue                 62/62    100.00%
  language/statementList                      48/60     80.00%
  language/future-reserved-words              55/55    100.00%
  language/comments                           51/51    100.00%
  language/computed-property-names            14/48     29.17%
  language/line-terminators                   41/41    100.00%
  language/global-code                        32/38     84.21%
  language/reserved-words                     26/26    100.00%
  language/keywords                           25/25    100.00%
  language/identifier-resolution              13/13    100.00%
  language/punctuators                        11/11    100.00%
  language/rest-parameters                    10/11     90.91%
  language/source-text                         1/1     100.00%
  all of stage 1a                           6675/7341   90.93%
```

The 666 that fail, by cause: classes used by tests that do not say so in their tags (494), generator functions likewise (103), regular expression literals (37), library that stage 1b brings (`String.prototype.replace` and `split`, `Array.prototype.sort`, `Date`, `RegExp`, `ArrayBuffer`: 23), async functions (4), `super` in object-literal methods (3), BigInt (2). No stage 1a test fails on the semantics of something stage 1a implements.

With a collection at every allocation, `language`, `annexB/language`, `harness` and `built-ins/{Array,Object,Function,JSON,String}` (33,441 tests, 62,929 runs) give the same verdict for every run as without (18,056 tests pass either way; three runs of tail-call tests fail on the deadline instead of the stack limit).

One test of the suite contradicts another and the standard: `staging/sm/regress/regress-602621.js` expects a function named `arguments` declared in a block to replace the arguments object of the enclosing function. B.3.2.1 with 10.2.11 step 22.f says it does not, and `annexB/language/function-code/block-decl-func-skip-arguments.js` tests that. The engine follows the standard; the staging test fails.

### What runs

- **All of the stage 1a language**: every operator with its abstract operations (ToPrimitive, ToNumber, ToString, ToPropertyKey, abstract and strict equality, relational comparison, `instanceof` with `@@hasInstance`, `in`, `typeof`, `delete`, `void`, comma, conditional, `**`, `??`, logical assignment, optional chaining); template literals; object and array literals with getters, setters, computed keys, `__proto__`, spread; functions and arrow functions with default and rest parameters, `arguments` mapped and unmapped, `new`, `new.target`, `this` in every call form; closures with TDZ and per-iteration `let`; `var`, `let`, `const`; `if`, loops, `for-in`, labels, `switch`, `with`, `try`/`catch`/`finally` with completion values; strict and sloppy code; direct and indirect `eval` with their declaration rules; `Function()`; global declaration instantiation; Annex B function hoisting in blocks.
- **From later stages, because the core made them cheap**: destructuring in declarations, parameters and assignments, object rest included; `for-of`; spread in calls and array literals; the iteration protocol with array and string iterators; tagged templates; `Symbol` with the well-known symbols; `Reflect`.
- **Not yet, each stopping the script with "not supported yet: ..." (never a wrong answer)**: classes and `super`, generators, async functions and `await`, modules and `import()`, BigInt, regular expression literals, `using`, functions with more than 96 parameters.
- **Library**: `Object` (constructor, 21 static methods, the prototype with `__proto__`), `Function` (constructor, `call`, `apply`, `bind`, `toString` with source text, `@@hasInstance`), `Error` and the six native errors with `cause`, `Array` (`isArray`, `of`, and `concat`, `entries`, `every`, `filter`, `forEach`, `includes`, `indexOf`, `join`, `keys`, `lastIndexOf`, `map`, `pop`, `push`, `reduce`, `reverse`, `shift`, `slice`, `some`, `toString`, `unshift`, `values`), `String` (`fromCharCode`, `charAt`, `charCodeAt`, `concat`, `indexOf`, `lastIndexOf`, `slice`, `substring`, `toLowerCase`, `toUpperCase`, `trim`, iterator), `Number` (all of it; conversions in `src/numconv.rs` agree with V8 digit for digit), `Boolean`, `Symbol`, `Math` (constants and 24 functions), `JSON.stringify`, `Reflect`, `eval`, `isNaN`, `isFinite`, `parseInt`, `parseFloat`, `globalThis`. Everything else is stage 1b.

### The native interface

Built-in functions are plain Rust functions written against `Cx`, the context of a running agent. The whole library in `src/builtins/` is written this way, and so are host functions (`examples/js.rs` defines `print`, `harness/test262/interp.rs` defines `$262`). The rules, also at the top of `src/vm/native.rs`:

1. **Signature** `fn(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value>`, described by a `static NativeSpec` (`NativeSpec::function(name, length, f)` or `::constructor(..)`). Arguments are read with `args.get(cx, i)` (undefined when absent), `args.len()`, `args.rest(cx, from)`; in a constructor `args.new_target` is `new.target` and `args.is_construct()` tells a `new` from a call.
2. **Errors** are returned: `Err(cx.type_error("..."))`, `range_error`, `reference_error`, `syntax_error`, or `Err(cx.throw(value))`; every error of an operation called is passed on with `?`. `JsResult<T>` is `Result<T, Thrown>`; the thrown value is kept by the agent, so `Thrown` is one byte and a termination (budget, memory) travels the same way and cannot be caught by mistake. Never panic.
3. **Anything that takes `&mut Cx` and returns a `JsResult` may run script**: `cx.call`, `cx.construct`, `cx.get`, `cx.set`, `cx.to_number`, `cx.to_string`, `cx.to_primitive`, `cx.to_property_key`, `cx.define_property_or_throw`, ...
4. **Garbage is collected only while script runs.** A function that runs no script needs to do nothing. Across a call into script, `this`, the arguments and everything reachable from them stay alive; a value the function made or fetched and still needs afterwards is kept with `cx.root(value)` (released when the function returns) or by storing it into an object that is alive. A missing root cannot corrupt memory: object, string and symbol references carry a generation, a stale one is detected on use and stops the script with an internal error. `--engine interp-stress` and `Agent::set_gc_stress(true)` make a missing root fail on the first run.
5. **Long loops** that call no script call `cx.tick()?` once per iteration, so that the budget stops them.
6. **Recursion in Rust** over a structure the script built (nested arrays in `JSON.stringify`, a chain of bound functions) calls `cx.check_stack()?` once per level.

The complete example, `Array.prototype.map` without species:

```rust
fn array_map(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    let length = cx.length_of(object)?;
    let callback = args.get(cx, 0);
    if !cx.is_callable(callback) {
        return Err(cx.type_error("callback is not a function"));
    }
    let this_arg = args.get(cx, 1);
    // `result` is not reachable from anything yet: root it, since the
    // callback runs script. `object` came from `this` (or is a fresh
    // wrapper, so root it as well).
    let result = cx.new_array(0);
    cx.root(Value::object(result));
    cx.root(Value::object(object));
    for index in 0..length {
        let key = cx.index_key(index);
        if cx.has_property(object, key)? {
            let value = cx.get_of(object, key)?;
            // `value` is passed to the call, which keeps it alive.
            let mapped = cx.call(
                callback,
                this_arg,
                &[value, Value::number(index as f64), Value::object(object)],
            )?;
            // Stored at once: no root needed for `mapped`.
            cx.create_data_property_or_throw(result, key, mapped)?;
        }
    }
    Ok(Value::object(result))
}

static ARRAY_PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("map", 1, array_map),
    // ...
];

// In the function that creates the intrinsic:
cx.define_functions(array_prototype, ARRAY_PROTOTYPE);
```

What a library author uses, by file (the library lives in this crate, so the few crate-visible items among these are available to it):

- `src/vm/convert.rs`: `to_boolean`, `to_number`, `to_numeric`, `to_integer_or_infinity`, `to_int32`, `to_uint32`, `to_length`, `to_relative_index`, `to_string`, `to_rust_string`, `to_object`, `to_primitive(value, Hint)`, `to_property_key`, `strict_equals`, `loose_equals`, `same_value`, `same_value_zero`, `compare`, `type_of`, `instance_of`, `get_v`, `get_method`, `invoke`.
- `src/vm/object.rs`: `new_object`, `new_object_with_proto`, `new_array`, `array_from`, `string`, `string_from_units`, `string_units`, `string_lossy`, `key`, `get`, `get_of`, `get_named`, `set`, `set_or_throw`, `has_property`, `has_own_property`, `get_own_property`, `define_own_property`, `define_property_or_throw`, `create_data_property`, `create_data_property_or_throw`, `delete`, `delete_or_throw`, `own_keys`, `get_prototype_of`, `set_prototype_of`, `is_extensible`, `prevent_extensions`, `is_callable`, `is_constructor`, `is_array`, `length_of`, `prototype_from_constructor`, and the types `Prop` and `Descriptor`.
- `src/vm/native.rs`: `native_function`, `native_function_with` (a function with captured values, read with `args.captured(cx, i)`), `define_functions`, `define_function`, `define_value`, `define_accessor`, `make_constructor`, `index_key`, `call`, `construct`, `list_from_array_like`.
- `src/vm/interp.rs`: `iterate(iterable, |cx, value| ...)`, `get_iterator`, `iterator_step`, `iterator_close`.
- `src/vm/mod.rs`: the errors, `root`, `tick`, `check_stack`, `intrinsic(Intrinsic::..)`, `current_realm`, `global_object`.
- **Adding a built-in object**: add its intrinsics to the `intrinsics!` list in `src/vm/mod.rs`, its global name to `GLOBALS` in `src/builtins/mod.rs`, and a `create` function called from the `match` there. Intrinsics are made when first used (the global object holds a marker until then), and the functions of a `define_functions` table are made when first read, so a realm starts at 4.7 KB and a library that is not used costs nothing. An object with internal state gets a `Kind` in `src/heap/mod.rs` and keeps its state in internal slots (`cx.new_object_of(kind, proto, slots)`), which the collector traces like properties.

### Limits

Every limit is in `Limits` (per agent); the defaults are for a web page.

| Limit | Default | When it is reached |
| --- | --- | --- |
| Script frames | 10,000 | `RangeError: Maximum call stack size exceeded`, catchable |
| Registers of all frames | 1,000,000 | the same |
| Nested entries from native code into script | 400, and 640 KiB of machine stack | the same |
| String length | 2^28 code units | `RangeError: Invalid string length`, catchable |
| Heap | 256 MiB, checked when the collector runs; a quarter more between collections | the script stops (`Termination::OutOfMemory`); not catchable |
| Budget: loop iterations plus calls (`Limits::budget`, `Agent::set_budget`) | none | the script stops (`Termination::Budget`); not catchable |
| Deadline, stop flag (`Agent::set_deadline`, `Agent::stop_flag`), looked at every 8,192 budget units | none; the test262 engine sets a deadline per run | the script stops (`Termination::Budget` / `Stopped`) |
| Nesting of the source | the parser's 2,500 | `SyntaxError` |

A script calls no Rust recursion for its own calls, so the frame limit costs no machine stack; the machine stack is used by native functions that call back into script, which is what the third row bounds. The host needs about 1 MiB of stack where it enters the engine.

### Own tests

- `tests/interp.rs`: about a hundred programs with their results (the results were checked against Node 24), each also run with a collection at every allocation; 12 allocation-heavy programs under the same stress; host roots and persistent handles; every limit (deep recursion through script, getters, callbacks and `toString`; nested arrays 100,000 deep through `JSON.stringify` and `String`; 20,000 bound functions; long strings; the heap cap; 11 kinds of runaway code against the budget; the stop flag and the deadline); two realms sharing an array; a host function written against the native interface; one compiled script run by four agents on four threads.
- `tests/interp_robustness.rs`: about 59,000 programs run under tight limits, none may panic, overflow the stack, run on, or end in an internal error: the 5,363 inputs of the parser suites run as scripts (an eighth of them also under stress), six prefixes of each, every prefix of 38 programs that exercise the machine, 19,000 mutations of those programs (pieces replaced, removed, inserted, repeated), and splices of suite files.
- Unit tests in `src/heap/`, `src/value.rs`, `src/bytecode.rs`, `src/numconv.rs`.

## Parser scores

### test262 (parse phase)

Measured on `engine/conformance/test262` (commit `4db99ac4`, 53,801 tests). The runner's default engine only parses: a test with `negative: phase: parse` must be rejected, every other test must parse, in each mode the test applies to (sloppy and strict, or module, or raw), and every harness file must parse.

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
  --engine <name>          parse-only (default), interp, interp-stress
```

`cargo test` runs the runner's own tests and a slice of the suite (`tests/test262.rs`; skipped with a message when the suite is not on disk). The whole suite as a test: `cargo test -p feather-js --release --target-dir target/js --test test262 -- --ignored`.

How the runner works (`harness/test262/`):

- `meta.rs` reads the front matter with its own reader for the YAML subset the suite uses (block and flow sequences and mappings, plain and quoted scalars, `|` and `>` block scalars, comments). It never fails: what it cannot read is recorded as a problem of that file. All 53,801 files read without one.
- `runner.rs` knows the rules of `INTERPRETING.md`: two runs per test (as is, and with `"use strict";` in front) unless `onlyStrict`, `noStrict`, `module` or `raw` says otherwise; `assert.js`, `sta.js`, `doneprintHandle.js` for `async` tests, then the `includes`; `_FIXTURE` files are not tests; the three negative phases; the `Test262:AsyncTestComplete` protocol. It runs tests on all cores and counts a panic of the engine as a crash.
- `engine.rs` is the interface an engine implements: `trait Engine { name, last_phase, unsupported_features, run(&Scenario, &mut dyn Host) -> Outcome }`. `ParseOnly` is the default; `interp.rs` has `Interp`, the interpreter (`--engine interp`, `--engine interp-stress`). A negative test for a phase the engine does not reach passes when the engine got that far without an error, so the same runner serves the parser now and the interpreter later.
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
// Code that arrives at run time: `eval` (19.2.1.1) and the Function constructors (20.2.1.1.1).
pub fn parse_eval(source: &str, context: EvalContext) -> Result<Program, Vec<SyntaxError>>;
pub fn parse_function_parts(params: &str, body: &str, kind: DynamicFunctionKind) -> Result<Program, Vec<SyntaxError>>;
pub fn dynamic_function_source(params: &str, body: &str, kind: DynamicFunctionKind) -> String;
// The interpreter: see "The interpreter" above.
pub fn compile_script(source: &str) -> Result<Script, CompileError>;   // Script is Send + Sync: compile once, run in many agents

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
- (These notes were written for the compiler in `src/compile/`, which follows them; they stay as the description of the tree.)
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
| `src/debug.rs`, `src/lib.rs` | 1,215 | printer of trees and of bytecode, public entry points |
| `src/compile/` | 5,386 | `scope` (binding resolution, TDZ, Annex B hoisting, what lives in registers and what in environments), `mod` (functions, declarations), `expr`, `stmt` |
| `src/bytecode.rs`, `src/value.rs` | 1,203 | the instruction set and compiled code; the 8-byte value |
| `src/heap/` | 3,051 | `mod` (object records, slots, elements, symbols, accounting), `shape` (shapes, dictionaries), `string` (flat strings, ropes, interning), `gc` (mark and sweep) |
| `src/vm/` | 6,382 | `mod` (agent, realms, limits, roots), `interp` (the loop, calls, exceptions, iteration, `eval`), `object` (the object model), `convert` (the abstract operations), `env` (environments, global declarations), `native` (the native interface) |
| `src/builtins/` | 3,249 | the library so far: `object`, `function`, `error`, `array`, `primitives` (String, Number, Boolean, Symbol, Math, JSON, Reflect), `global` |
| `src/numconv.rs` | 3,378 | number to string and back: `toString(radix)`, `toFixed`, `toExponential`, `toPrecision`, `parseInt`, `parseFloat`, StringToNumber; 2,500 lines of it are tests against V8's output |
| `tests/` | 6,114 | parser suite, newer syntax, parser robustness, dynamic code entry points, the interpreter's programs and limits, the interpreter's robustness, the test262 runner and a slice of the suite |
| `harness/test262/` | 2,352 | the test262 runner: front matter, modes and verdicts, report, the `Engine` trait, the interpreter as an engine |
| `harness/suite.rs`, `harness/differential.mjs` | 522 | runner of the parser suite; differential script |
| `examples/` | 1,078 | `test262`, `conformance`, `dump`, `nesting`, `verdict`, `js` (runs scripts), `bench` (the loops of `DESIGN.md`) |
| `examples/exec_spike.rs`, `examples/gc_spike.rs`, `harness/spike/` | 1,867 | the experiments of `DESIGN.md`: three throwaway interpreters and a mark-and-sweep heap. `exec_spike.rs` has the crate's only `unsafe` code, two unchecked register accesses that measure what bounds checks cost; it is an example, and the library forbids `unsafe` |
| `tools/` | 526 | Python scripts: generator of `property_names.rs`, the stage counts of `DESIGN.md`, the npm bundle for `dump --stats`, `score.py` (a test262 run by stage), `failures.py` (failures by reason) |
