# The JavaScript interpreter: design

Status: a plan, with measurements where a choice depends on a number. Written 2026-11-24 against ECMA-262 (the living draft) and test262 at commit `4db99ac4`, when only the parser, the test262 runner and three small experiments existed. **Stage 1a was built on 2026-11-25** (section 14), **stage 1b plus `RegExp`, `BigInt` and `Date` were completed on 2026-11-27** (section 15), and **stage 2 (classes, generators, `Map`/`Set`/`WeakMap`/`WeakSet`, `Proxy`/`Reflect`, ES2025/ES2026 `Iterator` helpers) was completed on 2026-11-28** (section 16). Sections 0 to 13 are the plan as it was written; sections 14 to 16 say what was built, what the measurements became, and every place where the code departs from the plan, with the reason. Where a paragraph below is no longer true of the code it carries a pointer to sections 14–16.

## Decisions that need the owner

**1. No JIT compiler, and no `unsafe` in the JavaScript engine.** The design keeps `#![forbid(unsafe_code)]` for the whole engine: values are 8-byte numbers, every object is named by an index, and the interpreter is a `match` in a loop. Measured cost of the safety: 0 to 10% on the interpreter's inner loop (section 2). The price is the speed ceiling. On the four loops measured here the planned interpreter runs at about the speed of V8's own interpreter, and V8 with its compilers is 5 to 12 times faster than either (section 1). Pages that compute heavily (games, codecs in script, large frameworks rendering big lists) will be slower than in Chrome by that kind of factor; ordinary pages spend most of their time in the DOM, layout and network. In return a bug in the engine yields a wrong value or an error, not memory corruption; the process never needs writable-and-executable memory; and a tab's engine state is a handful of vectors that start empty. *Recommendation: accept it. Revisit only if a measurement on real pages, once there is an engine to measure, says the interpreter is what users wait for.*

**2. `Intl` comes from the ICU that ships with Windows; Temporal comes last.** `Intl` (ECMA-402) needs locale data that cannot be written here: collation, number and date patterns, plural rules, segmentation. Windows provides it: `C:\Windows\System32\icu.dll` on this machine is ICU 72.1 with a 31 MB data file and the time-zone database. Using it means a C++ binding in the platform layer (like `gfx` and `net`), results that vary with the Windows build, and tests that fail where Windows' ICU is older than the suite expects. Temporal is 4,629 tests of the main suite plus 2,040 under `intl402` (12.4% of test262) for an API that web pages have barely started to use; it is own code, but a great deal of it. *Recommendation: say yes to Windows' ICU for `Intl`, schedule it after everything in stages 1 to 6 below, and schedule Temporal after that. Until then both are reported as "not attempted", not hidden.*

**3. What "done" means for the interpreter milestone.** The suite has 53,801 tests. 2,809 of them (5.2%) need things this plan does not intend to build: proposals that are not yet stage 4 in the pinned `features.txt` (decorators, `import defer`, source-phase imports, `ShadowRealm`, the Intl era and month-code proposal, a few more) and proper tail calls, which no browser engine ships. Stages 1 to 3 below (the language, the core library, promises, modules) make 35,881 tests (66.7%) runnable; stages 4 to 6 bring that to 44,700 (83.1%). *Recommendation: the milestone is stages 1 to 3 with at least 60% of all test262 tests passing and no crash; the next milestone is stages 4 to 6 with at least 72%. The runner always prints the score over the whole suite, so nothing is excluded from the number, only from the target.*

## Summary of the choices

| Question | Choice | Measured |
| --- | --- | --- |
| Execution | Compile each function to register bytecode (32-bit instructions), run by a loop over explicit frames | 2.2 to 2.7 times faster than walking the tree, 1.0 to 1.4 times faster than a stack machine; V8's interpreter is 0.7 to 1.2 times our time |
| Values | 8 bytes, NaN-boxed, objects by `u32` index; safe Rust | Same speed as a 16-byte enum (between 10% faster and 4% slower); unchecked indexing would gain 0 to 11% |
| Objects | Fixed 16-byte record per object plus 8-byte slots; shapes (hidden classes) with a transition tree; dense elements with holes; dictionary fallback | Sizes computed, access speed not measured |
| Strings | UTF-16 semantics; flat storage, one byte per unit when all units are below 256, else two; concatenation ropes; property keys interned | 99.1% of the names and strings in 4.2 MB of real code fit one byte per unit |
| Collector | Non-moving mark-and-sweep, precise, stop-the-world first and incremental later; no generations at first | Full collection: 3 ms for 4 MB live, 24 to 31 ms for 13 MB live, 120 ms for 41 MB live, on a heap with no locality |
| Suspension | A generator or async function owns a copy of its frame: a program counter and its registers | Follows from the execution model |
| Regular expressions | Own backtracking matcher with an explicit stack and a step budget | Not measured; sized in section 7 |
| Limits | Frame count, register file size, heap cap, instruction budget checked at loops and calls | Not measured |
| First slice | Stage 1a: the 7,341 tests of `language/`, `annexB/language` and `harness/` that need only the core | Counted from the suite on disk (`tools/stages.py`) |

How to repeat every measurement is in section 12.

## 0. What the parser hands over, and what it must still learn

The parser gives a `Program`: an arena of 24-byte nodes, a function table, interned names (README, "Notes for the interpreter writer"). On 869 files of npm's own code bundled into one 4.24 MB script (`dump --stats`): 523,700 nodes, 14.4 MB of heap, 3.40 bytes per source byte, parsed in 35 ms.

The interpreter needs four additions to the parser, all small (three exist now; section 14):

- `parse_eval(source, context)`: direct `eval` code is parsed with knowledge of where it stands (strict or not, inside a function, a method, a derived constructor, a class field initializer), because `new.target`, `super` and `arguments` are allowed or forbidden by that.
- `parse_function_parts(parameters, body, kind)`: the `Function` constructor parses its two texts separately (20.2.1.1.1 CreateDynamicFunction).
- `Interner::lookup(&str) -> Option<Atom>`, to find a name without adding it.
- Later, for lazy compilation: parsing one function again from its span, and a mode that checks a function body for early errors without building its nodes.

The regular-expression validator (`src/regexp.rs`) recognises the whole pattern grammar and builds nothing. The matcher's compiler will be that code with output added.

## 1. Execution model: register bytecode

**Choice.** A compiler walks the tree once per script, resolves every name, and emits bytecode for a register machine. The tree is then dropped. An interpreter loop runs the bytecode over a stack of explicit frames; a JavaScript call does not recurse in Rust.

**The experiment** (`examples/exec_spike.rs`). Four programs (`harness/spike/*.js`): a counted loop of integer arithmetic, one of floating-point arithmetic, a loop calling a two-argument function, and recursive `fib(32)`. Each runs on three interpreters written for the purpose, all in safe Rust, all over the same value type and the same resolved variables:

- *tree*: a recursive walk over the parser's arena, with variables resolved beforehand into a side table indexed by node. This is tree walking at its best over the existing tree, not a walker that looks names up in maps.
- *stack*: one-byte opcodes with inline operands, operands on a value stack.
- *register*: 32-bit instructions, an opcode and three 8-bit register numbers, in the manner of Lua 5.

Neither machine has fused or specialised instructions (compare-and-branch, add-constant); both would gain from them. Nanoseconds per iteration, best of 7 runs, process pinned to one performance core of an Intel Core i5-12600KF at high priority (a second pinned run on another core agreed within 4%):

| Program | tree | stack | register | instructions per iteration, stack / register | V8 interpreter (`node --jitless`) | V8 with compilers |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| integer loop | 45.3 | 21.7 | 17.6 | 17 / 11 | 13.0 | 2.9 |
| float loop | 48.0 | 24.9 | 18.1 | 17 / 11 | 18.3 | 1.6 |
| call loop | 49.7 | 24.3 | 21.3 | 19 / 14 | 19.7 | 2.9 |
| `fib(32)`, per call | 32.4 | 15.0 | 14.5 | 10 / 8.5 | 17.7 | 2.1 |

(8-byte values; the 16-byte columns are in section 2. The Node figures are from the same machine, not pinned, Node 24.15.)

What the numbers say:

- The register machine is 2.2 to 2.7 times faster than walking the tree and 1.03 to 1.38 times faster than the stack machine. It executes about two thirds as many instructions, and dispatch (a bounds-checked fetch and a `match`) is the cost that matters in safe Rust, where threaded dispatch is not available.
- A plain `match` loop in safe Rust lands between 0.8 and 1.35 times the time of V8's hand-tuned interpreter on these loops. That comparison flatters us in one way: the spike has no interrupt check at loop ends and collects no type feedback. Expect a few percent for the check.
- The compilers in V8 are 5 to 12 times faster than any interpreter here. That is the ceiling decision 1 is about.

**Reasons beyond speed**, each of which would decide the matter alone:

1. *Suspension.* `yield` and `await` stop a function in the middle of an expression and continue later. With frames as data that is "keep the program counter and the registers" (section 6). A recursive tree walker has its state on the Rust call stack; stopping it needs a thread per generator, or rewriting the walker in continuation-passing form.
2. *Stack depth.* `function f() { f() }` must end in a `RangeError`, and a 200,000-term `a + b + c + ...` must evaluate. With explicit frames the first is a counter and the second is a loop in the compiler. A tree walker needs the stack-measuring device the parser has, on every call.
3. *Memory.* The tree costs 3.40 bytes per source byte and a walker must keep it. Bytecode for the four spike programs is a tenth of their tree (76 to 92 bytes against 696 to 936). For the npm bundle an estimate from the tree's shape (instruction counts per node kind, in `examples/dump.rs`) gives 411,000 instructions, 1.64 MB, 0.39 bytes per source byte, an eighth of the tree. This is an estimate, not a measurement.
4. *Sharing.* Bytecode is immutable data that refers to names through its own table. One compiled copy of a script can serve every tab that loads it, and the test runner can compile `assert.js` once for 100,000 runs.

**Shape of the bytecode.**

- An instruction is a `u32`: opcode in the low byte, then `A`, `B`, `C` of 8 bits each, or `A` and a 16-bit `Bx`. A prefix word widens the next instruction's operand for the rare large constant index or jump. (As built: an extension word follows instead; section 14.)
- A frame has at most 256 registers: parameters, local variables that no closure captures, temporaries. A function with more locals than fit (large minified scopes exist) keeps the excess in its environment record, which captured variables need anyway. This is a compile-time decision, never an error.
- Per function: instructions, a constant table (numbers, name ids, nested function ids, literal shapes), an exception-handler table, and a position table mapping instruction ranges to source spans for error messages and stack traces.
- Property instructions carry the index of an inline-cache slot. Caches live in a per-tab vector beside the code, so the code itself stays immutable and shareable. (As built: the index is there, the property caches are not; global names have a cache of another kind; section 14.)
- The loop decrements a budget at backward jumps and at calls; at zero it looks at the limits of section 9.

**First version compiles a whole script eagerly** and frees the tree. Lazy compilation of functions (keep the source text, compile a function when it is first called) is the next memory step: in the npm bundle 74% of the source bytes lie inside nested functions. It needs the parser additions of section 0 and is left out of stage 1 on purpose.

## 2. Values: 8 bytes, NaN-boxed, no `unsafe`

**Choice.** `struct Value(u64)`.

- A bit pattern below `0xFFF8_0000_0000_0000` is a double, stored as itself. Every NaN is stored as the canonical `0x7FF8_0000_0000_0000`, so no arithmetic result collides with the patterns above.
- The top 16 bits `0xFFF8` and up are tags; the low 48 bits are the payload:

| Tag | Type | Payload |
| --- | --- | --- |
| `FFF8` | 32-bit integer (an optimisation of Number, not a separate type) | the integer |
| `FFF9` | `undefined`, `null`, `true`, `false`, and two internal markers: array hole, uninitialised binding | a small code |
| `FFFA` | object | 32-bit index into the object records, 16-bit generation |
| `FFFB` | string | 32-bit index into the string records, 16-bit generation |
| `FFFC` | symbol | index into the symbol table |
| `FFFD` | BigInt | index into the BigInt records |

Everything is built with `f64::to_bits` and `f64::from_bits`, which are safe. `typeof` is a comparison of the tag. Small integers take the fast path in arithmetic and fall back to doubles on overflow and for `-0`.

**The experiment** (same spike, register machine, nanoseconds per iteration, second pinned run):

| Program | 16-byte enum | 8-byte NaN box | 8-byte, registers unchecked (`unsafe`) |
| --- | ---: | ---: | ---: |
| integer loop | 16.95 | 17.60 | 16.13 |
| float loop | 20.17 | 18.06 | 18.27 |
| call loop | 23.47 | 21.26 | 19.77 |
| `fib(32)` | 14.99 | 14.54 | 12.99 |

The 8-byte form is as fast as a Rust enum (4% slower to 10% faster) and halves every register, every property slot and every array element. Removing the bounds checks on register access gains between nothing and 11%. That is the whole measured price of `#![forbid(unsafe_code)]` in the inner loop, and the engine will pay it.

**What would require `unsafe`, and is therefore not done:** raw pointers inside values instead of indices (saves one checked index per object access); unchecked register and heap access (0 to 11% above); threaded dispatch through computed jumps; a JIT; viewing the bytes of an `ArrayBuffer` as a slice of `f64` or `u32` (the safe form is `from_le_bytes` per element, which typed arrays will use). Calls into Windows (time zones, ICU) need `unsafe` too, and belong in the platform crates, not here.

**Index plus generation.** An object reference is an index into a vector, so a stale reference cannot touch freed memory, but it could name whatever object reuses the slot. Each record therefore carries a 16-bit generation, incremented when the slot is freed, and a reference carries the generation it was made with. A mismatch on access is an internal error, reported, never followed. This is a defence against bugs in the engine's own rooting (section 3), cheap because the record is being read anyway. Its cost is not yet measured.

## 3. The heap and the garbage collector

**Where things live.** One `Heap` per *agent* (a tab's set of same-origin documents; section 8). It is a few vectors:

- `objects: Vec<ObjectRecord>`, 16 bytes each: shape id, index of the slot block, index of the elements block or of the kind-specific payload, and a word of kind, flags and generation.
- `slots`: one store of 8-byte values in blocks of power-of-two sizes with free lists. An object's named properties are a block; an array's elements are a block. A block has exactly one owner.
- Typed side tables for what is not a plain value: closures (code id, environment), bound functions, `Map` and `Set` tables, array-buffer bytes, dates, compiled regular expressions, proxies, host-object ids. (As built: internal slots of the object instead, for everything stage 1a has; section 14.)
- `strings`, `symbols`, `bigints`: records and their data (section 5).
- `environments`: scope records for captured variables (section 6). (As built: object records; section 14.)
- Mark bits: one bit per record, in a separate bitmap.

No per-object allocation from the system allocator, no reference counts, no `Rc`. An object `{x, y}` costs 32 bytes (record plus two slots) and shares its shape with every object built the same way.

**Collector: precise, non-moving mark-and-sweep.**

*The experiment* (`examples/gc_spike.rs`): the layout above (reduced to an 8-byte record and four slots per object) with a random tree of objects, a twentieth of the references cut so that part is garbage. References have no locality, which is the pessimistic case. Best of 5, not pinned:

| Objects | Heap | Live | Mark | Sweep | Per live object |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 25,000 | 1.0 MB | 0.1 MB | 0.03 ms | 0.01 ms | 9 to 10 ns |
| 250,000 | 9.5 MB | 4.2 MB | 2.8 to 3.0 ms | 0.09 ms | 25 to 27 ns |
| 1,000,000 | 38.1 MB | 12.7 MB | 24 to 31 ms | 0.4 ms | 72 to 94 ns |
| 4,000,000 | 152.6 MB | 40.9 MB | 120 to 127 ms | 1.8 to 1.9 ms | 112 to 119 ns |

Marking costs what the processor's caches make of it: 9 ns per object when the heap fits in cache, over 100 ns when it does not. Sweeping is a walk over the bitmap, half a millisecond per million objects.

*What follows.* A tab with a few megabytes of live script data collects fully in about 3 ms, well inside a frame, with the simplest possible collector. At 13 MB live a full stop is 24 to 31 ms, more than a frame; at 40 MB it is a visible pause. So:

1. Start with stop-the-world mark-and-sweep. The marker is an explicit worklist from the first day (objects are visited from a `Vec`, never by recursion), so it can be stopped and continued.
2. Make marking incremental when a real page shows pauses: slices of about 2 ms between stretches of script, with a write barrier that re-queues an already-marked object when a reference is stored into it. Every store goes through a few functions of the interpreter, so the barrier has few places to live.
3. Generations are not planned. They need the same barrier plus a remembered set, and they pay off for allocation-heavy programs; the measurements to justify them do not exist yet. Because objects never move, "sticky mark bits" would add generations later without changing the layout.

*Compaction comes cheap in this layout.* Records never move (references are indices to them). A slot block has one owner, so blocks can be slid together and the owners' indices updated without touching any other value. The collector will do that when free space in the slot store exceeds a threshold, and when a tab goes to the background.

*When to collect.* When the bytes allocated since the last collection exceed the larger of 1 MB and the bytes that survived it. The heap stays within about twice its live size. A hidden tab gets one full collection, compaction, and `shrink_to_fit` on its vectors.

**Roots.**

- The register file: every register of every frame is a value, so the stack is scanned precisely.
- Suspended generators, pending jobs, module records, the realm's intrinsics, the template registry.
- *Native code.* A built-in written in Rust holds values in Rust variables, which the collector cannot see. Two rules make that sound. First, collection happens only at *safepoints*: the interpreter's budget check, and explicit `vm.safepoint()` calls in long native loops. An allocation never collects; it only raises the request. Second, a native function that keeps a value across anything that can reach a safepoint (a call back into script, mainly) keeps it in its own registers: a native call gets a small window of the register file like any other call. Violations are bugs; the generation check of section 2 turns them into reported errors, and a stress mode that collects at every safepoint will run in the test suite.
- *The host.* The embedder keeps script values (event listeners, callbacks, wrappers) either in a table of persistent roots it adds to and removes from explicitly, or reports them when asked: the collector calls `Host::trace(tracer)` once per collection, after the engine's own roots.

**Host objects (DOM nodes).** A node lives in the DOM crate's arena. Its script wrapper is an object record of kind *host* with the interface id and the node id as payload. Wrappers are created when a node is first handed to script and found again through a per-realm table. The two heaps reference each other, and the script collector decides for both:

- A wrapper that has been given properties, or whose node carries script state (listeners), is reported by `Host::trace` as long as its node is reachable in the DOM. That handles cycles such as a listener closure that refers to its own element.
- A wrapper keeps its node alive: the DOM does not free a node while a live wrapper names it.
- After sweeping, the engine hands the host the list of host ids whose wrappers died. Host code never runs during a collection.

**Finalisation.** Sweeping drops the Rust payloads (buffer bytes, tables). `WeakRef` targets and `WeakMap` keys are processed after marking, ephemerons to a fixpoint; `FinalizationRegistry` callbacks are queued as jobs, as the specification requires.

**Memory first, for many small tabs.**

- The heap is vectors that start empty; there is no reserved young generation or semispace.
- Built-ins are created on first touch. A realm starts with a global object whose standard properties are *lazy slots*: a marker that the first read replaces with the real constructor or function, built from a static descriptor table that is shared by the whole process as read-only data. A page that uses a twentieth of the library allocates about a twentieth. Target, to be measured when it exists: an idle realm under 100 KB of heap. The same mechanism keeps the test runner fast: 103,360 fresh realms per run.
- Compiled code is shared between tabs (section 1).
- Background tabs are collected, compacted and shrunk.
- A hard cap per agent (section 9).

## 4. The object model

**Shapes.** An object record names a *shape*: a node of a transition tree, per agent. A shape says: parent shape, the property added at this step (key, attributes, slot index), and, at the root of each tree, the prototype. Objects built by the same code share shapes, so `{x, y}` stores two values and nothing else. A shape with more than a handful of properties builds a lookup table on first use; small shapes are searched linearly.

- *Attributes* (writable, enumerable, configurable) are in the shape. An *accessor* property's slot holds a reference to a getter and setter pair and the shape marks it as such.
- *Changing* an attribute or the prototype moves the object to another branch of the tree. *Deleting* the last-added property steps back to the parent; deleting any other, or growing past a limit (64 properties to begin with), turns the object into *dictionary mode*: its own ordered hash table, no sharing.
- *Enumeration order* (integer keys ascending, then strings, then symbols, each in insertion order) falls out of the transition chain and the ordered dictionary.

**Elements.** Properties whose key is an array index live apart from named properties.

- *Dense*: a block of values, with a hole marker for missing elements (`[1, , 3]`, `delete a[1]`). Reads of a hole continue to the prototype, as the specification requires.
- *Sparse*: when an assignment would leave the block mostly holes (`a[1e6] = 1`), the elements become an ordered map from index to value.
- *Slow*: elements with attributes (a frozen array, a getter at an index) use the map form with attributes.
- An array's `length` is a field of the object, with the special rules of 10.4.2.

**Prototype chains and inline caches.** A lookup walks own shape, then the prototype's, and so on. The instruction's cache remembers, for one receiver shape, either the slot (own property) or the holder and slot (prototype property). A prototype hit stays valid while a per-agent *prototype epoch* is unchanged; the epoch is bumped whenever an object that serves as a prototype gains, loses or reconfigures a property, or any prototype is replaced. That is coarse and simple. Finer invalidation is a later refinement if method-heavy code turns out to miss caches. None of this is measured yet.

**Exotic objects.** The record's *kind* selects the implementation of the eleven essential internal methods: ordinary, array, string wrapper, arguments, typed array, module namespace, bound function, proxy, host object. All property access in the engine goes through one function per internal method that tests for *ordinary* first and dispatches otherwise. Proxies arrive in stage 2, but this dispatch exists from the first day, so adding them touches one `match` arm per method and not the callers. `document.all` needs one flag on the record ([[IsHTMLDDA]]: `typeof` says `undefined`, it is falsy, it equals `null` loosely).

**Functions.** A closure is an object whose payload is a code id and an environment. A built-in is an object whose payload is an index into the static table of native functions. Both get `length`, `name` and (for constructors) `prototype` lazily.

## 5. Strings

- **Semantics:** a string is a sequence of 16-bit code units; lone surrogates are legal. The parser already keeps them (its atoms are WTF-8).
- **Storage:** flat and immutable, in one of two widths. If every unit is below 256 the string is stored one byte per unit, otherwise two bytes per unit. Measured on the npm bundle: of 18,021 distinct names and string literals, 98.92% are ASCII and another 0.16% fit Latin-1, so one byte per unit covers 99.1%. Indexing is O(1) in both widths, which UTF-8 storage would not give.
- **Ropes:** yes, in one form. `a + b` on long operands makes a concatenation record (left, right, length); the first operation that needs the characters flattens it in place, iteratively. Without this, building a page of text with `s += piece` in a loop is quadratic, and pages do that. Short results are copied directly. No substring sharing: `slice` copies, so a small piece never keeps a large parent alive.
- **Property keys are interned.** A key is a `u32`: a name id in the agent's name table (the parser's `Interner` design: one byte buffer, one offset table), an array index, or a symbol id. Comparing keys is comparing integers; shapes and caches are keyed by them. A string used as a computed key (`o[s]`) is interned at that moment and remembers its name id, so the second use does not hash. Canonical index strings (`"12"`) become integer keys. The name table takes part in collection, so names made only for computed keys do not accumulate.
- **Small things:** the 256 one-unit Latin-1 strings exist once. A string record caches its hash.
- Literals in code are name ids in the constant table; the string value is made when first needed.

## 6. Scopes, calls, suspension, errors, jobs

**Resolution.** The compiler's first pass builds the scopes the parser does not export and classifies every identifier:

- *register*: a parameter or variable no closure captures;
- *environment slot*: captured by an inner function, addressed by (hops, index) known at compile time;
- *global*: a property of the global object, or a binding of the global lexical scope, through an inline cache;
- *dynamic*: looked up by name at run time, inside `with` and in functions the parser flags `DIRECT_EVAL` (a sloppy direct `eval` can add variables). Those functions keep all bindings in named environments. They are rare and slow, as in every engine.

The pass also does hoisting, the temporal dead zone (an *uninitialised* marker and a check wherever the compiler cannot prove the declaration ran first), per-iteration copies of `let` loop variables (only when the body captures them), and the Annex B.3.3 rules for functions in blocks.

**Environments** are heap records: a parent and a block of slots. A function that captures nothing allocates none.

**`this` and friends.** `this` is a register, filled at the call according to the function's strictness. An arrow function reads the enclosing `this`, `arguments`, `new.target` and home object as captured variables, which the parser's `USES_THIS` and `USES_ARGUMENTS` flags make cheap to decide. In a derived constructor `this` is uninitialised until `super()` returns. An `arguments` object is made only where it is used; the mapped kind (sloppy functions with simple parameters) aliases the parameters, which then live in the environment.

**Calls.** Frames are records on a `Vec`: code, program counter, base of the register window, environment. Arguments are evaluated into the top of the caller's window, which becomes the bottom of the callee's (the spike does this; nothing is copied). A built-in is called with the same window. When a built-in calls back into script (`map`, `sort`, getters reached from native code) the interpreter loop is entered again on the Rust stack; this is the only place where script nesting consumes native stack, and it is bounded by a counter (section 9).

**Generators and async functions.** A generator object owns a suspended frame: code, program counter, a copy of its registers, its environment, its active handlers. `yield` copies the window out of the register file and pops the frame; `next` pushes a frame and copies it back. A typical window is a few dozen values. `await` is the same suspension with a continuation registered on a promise; async generators add the request queue of 27.6. Nothing here depends on the native stack, which is why section 1 chose as it did.

**Exceptions.** Native code returns `Result<Value, Thrown>`. Bytecode has a handler table per function; a throw looks up the innermost range covering the program counter, unwinding frames until one is found. `finally` blocks are compiled once, entered with a register that says how to leave (fall through, return, rethrow, jump out). An error object records its stack (code id and position per frame) when created. Terminating a script (section 9) is a throw that no handler table catches.

**Jobs.** One queue per agent. Promise reactions, async continuations and registry clean-ups are appended to it. The embedder drains it at HTML's microtask checkpoints (`agent.run_jobs()`), that is, whenever script returns to the host with an empty stack. The test runner drains it after the test's script, until `print` is called or the queue is empty. Timers are the host's.

**Modules.** Module records, linking and evaluation follow 16.2.1.5: cyclic module records, the strongly-connected-component walk, asynchronous evaluation for top-level `await`. Loading is a host hook, `load(referrer, specifier)`, which the runner's `Host` trait already has. This is a large, exacting piece of stage 3.

## 7. Built-ins: order and size

All built-ins are Rust functions with one signature, listed in static tables (name, length, function), materialised lazily (section 3). Counts are the test files in the folders of `built-ins/` named in each row, at the pinned commit (the stage counts of section 11 differ a little, because a test there moves to the latest stage it needs).

| Order | What | Tests | Notes |
| --- | --- | ---: | --- |
| 1 | `Object`, `Function`, `Error` and native errors, `Boolean`, `Symbol` | 4,256 | The harness needs these before any test can pass: `assert.js` and `propertyHelper.js` (included by 5,242 tests) use `defineProperty`, `getOwnPropertyDescriptor`, `Function.prototype.call` and `bind`, `Array.prototype.join`. |
| 2 | `Array` | 3,083 | Large: some forty methods, each with holes, `length` edge cases, species, and later proxies as receivers. |
| 3 | `String` (without the regular-expression methods), `Number`, `Math`, `JSON`, the global functions | 2,099 | Number-to-string and string-to-number must round exactly; the parser already has the hard part for literals. `Math` uses `f64` methods; the suite tests special values and modest precision. |
| 4 | Iteration protocol and generator objects, `Map`, `Set`, `WeakMap`, `WeakSet`, `Reflect`, `Proxy`, `Iterator` helpers | 2,101 | `Proxy` is the demanding one: thirteen traps and their invariants, observable from every internal method. |
| 5 | `Promise`, the async function and generator objects, `AggregateError`, `DisposableStack` and its async twin, `SuppressedError` | 1,116 | Needs the job queue. |
| 6 | `RegExp` | 1,896, plus 342 under `String` | See below. |
| 7 | `Date` | 610 | Own arithmetic; own parser for ISO strings and the legacy formats pages rely on; local time from Windows through the platform layer. |
| 8 | `ArrayBuffer`, typed arrays, `DataView`, `Atomics`, `BigInt` | 3,618 | Bytes in a `Vec<u8>`, elements read with `from_le_bytes`. Eleven element types times about 35 methods, resizable and detached buffers. `BigInt` is own arbitrary-precision arithmetic, about 1,500 lines. `SharedArrayBuffer` stays single-threaded until workers exist. |
| 9 | `WeakRef`, `FinalizationRegistry` | 76 | Needs collector support (section 3). |
| 10 | Temporal | 4,616, plus 2,040 under `intl402/Temporal` | Own code and a lot of it: eight types, duration balancing and rounding, ISO calendar arithmetic. Named time zones need the database Windows' ICU carries; other calendars need ICU itself. |
| 11 | `Intl` | 1,354 in `intl402` outside its `Temporal` folder | See below. |

**The regular-expression engine** is own code: a backtracking matcher, because the language requires backtracking semantics (backreferences, lookaround, the specified order of alternatives).

- *Compiler*: from the pattern grammar the validator already recognises (three modes: Annex B, `u`, `v`) to a small instruction set (character, class, split, save, backreference, assertions, lookaround, counted loops).
- *Matcher*: a loop with an explicit backtrack stack on the heap, so pattern nesting and input length cannot overflow the native stack. It counts steps against the script's budget (section 9), which makes catastrophic patterns interruptible like any other long loop.
- *Case-insensitive matching*: the Canonicalize operation, simple case folding with `u` or `v` (a table generated from `CaseFolding.txt`) and upper-casing without.
- *Unicode properties*: the names are validated today (`src/property_names.rs`, generated from Unicode 18); the code points are still to come: General_Category, Script, Script_Extensions, 53 binary properties and 7 properties of strings, as range tables generated from the Unicode Character Database. Estimated at 150 to 250 KB of read-only data. The 469 generated tests of `built-ins/RegExp/property-escapes` walk every code point of a property, so they also test the interpreter's speed.
- *Everything else*: named groups, lookbehind (matching backwards), the `d` flag's indices, set operations and string alternatives under `v`, modifiers, `lastIndex` and sticky matching, and the `Symbol.replace`, `match`, `split` and `search` protocols, which are specification-heavy and account for several hundred tests.
- *Size*: estimated 5,000 to 7,000 lines of Rust plus generated tables. It is the largest single built-in before Temporal.

**`Intl`, plainly.** ECMA-402 is a thin API over a large body of locale data (CLDR): collation, number and date patterns, plural rules, list patterns, display names, segmentation rules, time-zone names. Writing that data, or the code that interprets it, is out of the question as "own code"; it is megabytes of data and a codebase larger than this whole engine. Windows can provide it. Verified on this machine (Windows 11 build 26300): `System32\icu.dll` version 72.1 with `C:\Windows\Globalization\ICU\icudtl.dat` (31 MB) and `zoneinfo64.res`. Its C API covers what `Intl` needs: `ucol_`, `unumf_`, `udat_` and `udatpg_`, `uplrules_`, `ulistfmt_`, `ureldatefmt_`, `ubrk_`, `uldn_`, `uloc_`, `ucal_`. The older Windows NLS functions (`CompareStringEx`, `GetNumberFormatEx`) are not enough: they have no plural rules, no skeletons, no parts. So `Intl` would be a specification layer here (option handling, locale negotiation, `resolvedOptions`, `formatToParts`) over a C++ binding to that DLL in the platform layer. Three cautions: the ICU version is whatever the user's Windows has (72 is Unicode 15 and CLDR 42, older than the suite expects in places); newer parts of ECMA-402 (`DurationFormat`, number-format ranges) need newer ICU or own code; and the pass rate cannot be predicted from here. It needs its own measurement before any promise.

## 8. Embedding

**Agent and realm.** An `Agent` owns a heap, a job queue and the limits. It is single-threaded and owns all its data, so it can move between threads between tasks. A `Realm` is a global object with its intrinsics; one per document, including same-origin frames, which share the agent's heap (objects may cross between them: 203 tests are tagged `cross-realm`). Compiled code is neither: it is shared, immutable data, linked into an agent by mapping its name table.

**Entry points.**

```rust
let script = feather_js::compile_script(source, options)?;   // early errors here; shareable
let value = agent.run_script(realm, &script, &mut host)?;    // may be re-entered
agent.call(function, this, &arguments, &mut host)?;          // listeners, callbacks
agent.run_jobs(&mut host);                                   // microtask checkpoint
```

The host state is passed into every entry rather than owned by the engine. A native function receives both the engine and the host, so a DOM binding can touch the document and call back into script without interior mutability or locks.

**Bindings out (script calls the DOM).** The embedder registers *interfaces* as static tables: name, parent interface, attributes (getter and setter functions), operations (name, length, function), constants. A binding function gets the engine, the host, the receiver as an (interface id, object id) pair, and the arguments. Interface objects and prototypes are built per realm on first touch, like every other built-in. The tables are meant to be generated from Web IDL later; the engine does not know Web IDL.

**Bindings in (the DOM calls script).** Listeners and callbacks are values the host holds as persistent roots or reports through `Host::trace` (section 3). Dispatch is `agent.call` followed by `agent.run_jobs` when the script stack is empty. An uncaught exception comes back as a value with message, script, line and column, for `window.onerror` and the console.

**Interleaving with the HTML parser.** The tree builder drives. At the end tag of a parser-blocking script it stops with its tokenizer state intact and calls `run_script`. If the script calls `document.write(text)`, that binding inserts the text at the tokenizer's insertion point and runs the tokenizer over it before returning, as the HTML specification describes; if that text contains another script, `run_script` is entered again inside the first. What this asks of the engine: evaluation is synchronous and re-entrant (it is: nested interpreter loops are what built-in callbacks already use, bounded by the same counter), the engine holds no state locked across a native call (it does not: host and engine are separate arguments), and compiling is separate from running, so deferred, async and module scripts can be compiled when they arrive and run when HTML says so. Compiling off the main thread is possible later for the same reason.

**The test runner** is the first embedder. `harness/test262/engine.rs` defines `Engine` and `Host`; the interpreter's implementation makes an agent and a realm, defines `print` and `$262` (`createRealm`, `evalScript`, `detachArrayBuffer`, `gc`, `global`, `agent`), runs the harness files from a cache of compiled scripts, then the test, then the jobs.

## 9. Security posture

**No JIT, at first and by default** (decision 1). What that buys:

- No memory that is both writable and executable, ever. The browser process can then turn on Windows' Arbitrary Code Guard for its content processes, which forbids creating executable pages at all.
- None of the bug classes that live in speculative compilers: wrong type assumptions, wrong bounds-check elimination, wrong side-effect modelling. Microsoft's Edge team reported in 2021 that about 45% of the CVEs issued for V8 from 2019 on were in its JIT compilers (their figure, not verified here).
- A much smaller engine to get right.

**Safe Rust throughout.** A logic error in the interpreter, the collector or a built-in can produce a wrong JavaScript value or an internal error. It cannot read or write outside a vector. The remaining risk is confusion *between script objects* through a stale index, which the generation check (section 2) detects.

**Never panic on input.** The engine rule holds for programs as well as source text: no `unwrap` on anything a script can influence, checked or wrapping arithmetic, heap growth through `try_reserve` so that exhaustion is the script's error, not the process's abort. The runner catches panics and counts them as crashes; the target is zero, as it is for the parser.

**Resource limits**, all per agent, all settable by the embedder. The values are starting points, not measurements:

| Limit | Mechanism | Start value | On exceeding |
| --- | --- | --- | --- |
| Script call depth | count of frames | 10,000 | `RangeError`, catchable |
| Register file | size of the vector | 1,000,000 values (8 MB) | `RangeError` |
| Native re-entry (script → built-in → script) | counter, plus the stack-bytes check the parser uses | 200 | `RangeError` |
| Heap | bytes in the heap's vectors, checked before growth | 256 MB | collect; if still over, terminate the script |
| String length | units | 2^28 | `RangeError` |
| Time | instruction budget at loop ends and calls; at zero, check a deadline and a stop flag | slices of about 50 ms | the host decides: continue, or terminate |
| Regular-expression steps, long built-in loops | counted against the same budget | | same |
| Parser | nesting 2,500, source 1 GiB (existing) | | `SyntaxError` |

*Terminating* a script unwinds every frame without running `catch` or `finally`, so a page cannot refuse to stop. The stop flag is an atomic boolean another thread may set, which is all the cross-thread interaction the engine needs.

`SharedArrayBuffer` and high-resolution timers, the raw material of timing attacks, are the embedder's to expose or withhold; the engine does not need either for itself.

## 10. Where the code goes

In this crate, as modules, until build time says otherwise: `compile/` (scopes, bytecode emitter), `bytecode.rs`, `vm/` (loop, frames, exceptions, suspension), `heap/` (records, slots, strings, collector), `object/` (shapes, internal methods), `builtins/`, `regexp/` (the validator grows into the compiler and matcher), `realm.rs`, `api.rs`. If the interpreter moves to its own crate later, the runner goes with it unchanged: `harness/test262` uses only `std` and this crate's public interface.

Size: other small engines suggest 40,000 to 60,000 lines of Rust for stages 1 to 6 (a recollection of their sizes, not a measurement).

## 11. Staged plan

Every test was assigned to the first stage at which it can run: the latest stage among its directory, its `features` tags, its `includes` and its flags (`async` and `module` need stage 3). `tools/stages.py` does it and prints the counts. The assignment sees only the path and the front matter: a test that uses a regular expression, a typed array or a promise without a tag or an include that says so is counted at the stage of its directory, which is too early. How many such tests there are is not known. 4,680 tests are `negative` with `phase: parse`; they pass on the parser alone and are included in the stage of their directory.

| Stage | Adds | Tests | Cumulative | Expected score after it |
| --- | --- | ---: | ---: | ---: |
| 0 | Parser only (today) | | | 8.7% (the 4,680 negative parse tests) |
| 1 | The language core and `Object`, `Function`, `Array`, `String`, `Number`, `Math`, `JSON`, `Error`, `Symbol`, globals | 16,067 | 29.9% | 32 to 34% |
| 2 | Iterators, destructuring, generators, classes, `Proxy`, `Reflect`, `Map`, `Set`, iterator helpers | 11,622 | 51.5% | 48 to 51% |
| 3 | `Promise`, async functions and generators, modules, `using` at run time | 8,192 | 66.7% | 59 to 63% |
| 4 | `RegExp`, `Date` | 3,260 | 72.8% | 64 to 68% |
| 5 | `ArrayBuffer`, typed arrays, `DataView`, `Atomics`, `BigInt` | 3,968 | 80.1% | 70 to 75% |
| 6 | `WeakRef`, `FinalizationRegistry`, `staging/` (1,404 of it SpiderMonkey's own tests) | 1,591 | 83.1% | 72 to 77% |
| 7 | Temporal | 4,629 | 91.7% | 79 to 85% |
| 8 | `Intl` through Windows' ICU (492 of these are Temporal's `Intl` tests) | 1,663 | 94.8% | 80 to 87% |
| not planned | Proposals below stage 4, tail calls (1,548 of these are `intl402/Temporal` tests tagged `Intl.Era-monthcode`) | 2,809 | 100% | |

The expected scores assume that a stage ends with 85 to 92% of its newly runnable tests passing (60 to 75% for `staging/sm`, 50 to 80% for `Intl`), and count the negative parse tests of later stages as passing from the start. That is an assumption about how such work goes, not a measurement: the first four fifths of a directory come quickly and the rest is edge cases. The score is over all 53,801 tests.

**Stage 1 comes first, in two slices.**

*1a, the first slice: the language.* The 7,341 stage-1 tests outside the library: `language/expressions` (2,992), `language/statements` (1,577), `annexB/language` (811), `eval-code` (288), `literals` (237), `function-code` (217), `identifiers` (208), `arguments-object` (126), `types` (110), `asi` (102), `block-scope` (94), `harness` (70) and the small directories. About 1,500 of them are negative parse tests, which pass today. To run a single one of the others the engine needs everything in sections 1 to 6 in its first form, plus enough of `Object`, `Function`, `Error` and `Array` for `assert.js` and `sta.js` to load. The 70 `harness/` tests are the canary: they test the harness files themselves. Expected at the end of 1a: about 6,300 of these passing, and the suite at about 18% (those, plus the negative parse tests of later stages).

*1b: the core library.* The 8,726 stage-1 tests of the library: `Object` (3,271), `Array` (2,722), `String` (838), `Function` (410), `Number` (324), `Math` (285), `JSON` (134), `annexB/built-ins` (128), the rest (614).

**Which parts are large, and why.**

- *Stage 1 is the largest piece of engineering although it is 30% of the tests*: it contains the compiler with all scoping rules (hoisting, the dead zone, `eval`, `with`, `arguments`, the Annex B function rules), the object model, the collector, the native interface and the first 8,600 library tests. Nothing can be measured until most of it exists.
- *Stage 2 is large by count but generated*: `class` is on 4,916 tests, destructuring on 6,637, generators on 4,129, most of them the same assertion over every syntactic position. Once a feature is right, its tests pass in blocks. Private names and `Proxy` invariants are the careful parts.
- *Stage 3* has the two most intricate algorithms of the specification outside Temporal: async generators and module evaluation with top-level `await`. 5,624 tests are `async` and need the job queue to pass at all.
- *The regular-expression engine* (stage 4) is sized in section 7.
- *Temporal and `Intl`* are each comparable to several earlier stages together, for the reasons in sections 7 and the decisions at the top.

**Speed of the suite.** A run is 103,360 scenarios. With lazy built-ins and cached harness bytecode the target is the whole suite in under two minutes on this machine; the parse-only run takes 1 second with warm files and about 55 seconds the first time, which is reading 54,000 files.

## 12. Repeating the measurements

From `engine/`:

```text
node conformance/fetch.mjs test262
cargo run -p feather-js --release --example test262 --target-dir target/js          # parse-phase score
cargo run -p feather-js --release --example exec_spike --target-dir target/js       # sections 1 and 2
node --jitless crates/js/harness/spike/run.mjs                                      # V8's interpreter
node crates/js/harness/spike/run.mjs                                                # V8 with compilers
cargo run -p feather-js --release --example gc_spike --target-dir target/js         # section 3
cargo run -p feather-js --release --example dump --target-dir target/js -- <file.js> --stats   # tree shape
python -I crates/js/tools/stages.py conformance/test262                             # section 11
python -I crates/js/tools/bundle.py <npm dir> <verdict.exe> <out.js>                # the npm bundle
```

The spike tables above were taken with the process pinned to one performance core at high priority; unpinned runs on this machine, which has efficiency cores and was busy, vary by 20% and more. The npm figures of sections 0, 1 and 5 are `dump --stats` on the output of `tools/bundle.py`, which wraps each of npm's `.js` files (as shipped with Node 24.15) in a function and keeps the 869 of 973 that parse as scripts that way.

## 13. Not verified

- Property access is not measured: shapes, inline caches and the prototype epoch are standard techniques described, not tried.
- The bytecode size for real code (0.39 bytes per source byte) is an estimate from node counts, with weights chosen by judgement.
- The spike covers arithmetic, locals and calls. It has no objects, strings, closures, exceptions, interrupt checks or collection; the real interpreter's instruction mix will differ.
- The collector experiment measures marking and sweeping of one object size on a synthetic graph. Allocation speed, the cost of the generation check, the write barrier and compaction are not measured.
- The idle-realm target (under 100 KB) and the two-minute suite target are goals.
- The expected scores per stage rest on the 85 to 92% assumption.
- Line counts for the engine and the regular-expression engine, and the size of the Unicode tables, are estimates.
- The ICU that Windows ships was checked for presence and version on one machine, not for whether its C API suffices for each `Intl` constructor.
- The figure of 45% for JIT-related V8 vulnerabilities is quoted from memory of Microsoft's 2021 article.

## 14. Stage 1a as built: what changed, and why

Stage 1a exists (2026-11-25): compiler, machine, heap and collector, limits, the native interface and the library the harness needs. Scores and how to run are in the README. This section lists every place where the code departs from sections 0 to 13, which are otherwise left as written, and what the measurements of sections 1 and 3 became.

**Scores against the plan.** Section 11 expected stage 1 as a whole to reach about 18% of the suite. Stage 1a alone, with a small part of the library, passes 20,056 of 53,801 (37.28%): 6,675 of the 7,341 stage 1a tests (90.93%), 13,733 of the 16,067 stage 1 tests, and about 6,300 tests of later stages that need nothing more than what is there (negative syntax tests the parser already rejected, tests of later features that only read a property). The assumption of 85 to 92% per stage held for 1a.

**Speed.** `cargo run -p feather-js --release --example bench --target-dir target/js`, best of five runs each, not pinned, on the development machine while it was in use (readings of separate invocations in brackets):

| Program | Spike, register machine | As built | Ratio |
| --- | ---: | ---: | ---: |
| integer loop | 17.6 | 18.3 [18.3 to 19.4] | 1.04 |
| float loop | 18.1 | 22.7 [22.7 to 23.4] | 1.25 |
| call loop | 21.3 | 40.9 [40.9 to 41.6] | 1.92 |
| `fib(32)`, per call | 14.5 | 31.2 [31.2 to 35.0] | 2.15 |

The straight-line loops are where the spike said. Calls cost twice the spike's. The spike's call pushed a three-field frame; the real one checks the callee's kind, finds its code through the agent's script table, binds `this` for sloppy code, fills missing parameters, checks the frame and register limits and the budget, and pushes a 56-byte frame (code, program counter, base, environment, callee, `new.target`, arguments, flags, realm). Three things found while measuring, the first two fixed:

- Global names were 12 to 19 ns each (two hash lookups); with the global-name cache below they are under 3 ns. `fib` has two per call.
- Reading a frame back as one 56-byte copy right after it was written field by field cannot be forwarded from the store buffer by the processor; reading the fields with the widths they were written with took 5 to 9 ns off every call.
- What remains is the length of the call path itself. Candidates, none tried: a fast path in the `Call` instruction for a closure of the running script (no table lookup, no out-of-line call), keeping the hot frame fields in locals across calls instead of reloading them, a smaller frame (callee, `new.target` and arguments are rarely read). None needs `unsafe`.

No use of `unsafe` was found necessary, and none is proposed. The measured price of safety in section 2 (0 to 11% for unchecked registers) is small beside the factor of two above, which is ordinary work.

**Memory.** An agent before any realm: 2.7 KB of heap. The first realm adds 4.7 KB (global object, the two root prototypes, lazy markers), a second realm 1.9 KB. After a script that touches `Object`, `Array`, `String`, `JSON`, `Math` and an error: 13.7 KB more. The idle-realm target of section 3 (under 100 KB) holds with a wide margin; it will grow with the library, in proportion to what a page touches. These are the heap's own figures (`Agent::heap_bytes`: its tables, free records included), not the process's.

**The suite's running time.** 11.5 s for all 53,801 tests on this machine with six threads (28 s was measured earlier with all cores while the machine was busy; the target was two minutes). Harness files are compiled once per process and shared by all threads, as section 1 planned; a realm per run is cheap because of the lazy library.

### Changes to section 0 (the parser)

Three of the four additions exist: `parse_eval(source, EvalContext)`, `parse_function_parts(params, body, kind)` with `dynamic_function_source`, and `Interner::lookup`. Parsing one function again from its span (for lazy compilation) does not; the compiler is eager, as section 1 planned for the first version. New open item: direct `eval` inside a class needs the private names in scope and the home object; `EvalContext` has the flags (`in_method`, `in_derived_constructor`, `in_class_field_initializer`) but the interpreter always passes `in_method: false` until classes exist. The text given to `eval` is converted with lone surrogates replaced, which is wrong for a string literal holding one inside the evaluated text; no test depends on it yet.

### Changes to section 1 (bytecode)

- **Extension words, not prefix words.** An instruction that needs a name, a wide slot number or a jump offset is followed by one more `u32` (`has_ext` in `src/bytecode.rs` lists them), instead of being preceded by a prefix that widens it. Decoding stays one fetch for the common instruction and never needs state from the previous one. Conditional jumps always carry a 32-bit offset in that word; `Jump` and `Loop` have a 24-bit offset in the instruction.
- **Fused instructions exist** where the compiler sees the pattern: compare-and-branch (`JumpIfNotLt` and its three siblings), add or subtract a small constant, increment. The spike had none.
- **No inline caches for properties yet.** Property instructions carry a site index in their extension word, and the per-function site table exists, but the slots hold only the name. A named property is found by walking the shape chain (at most 32 steps before the object becomes a dictionary) or by one hash lookup. Measured: 7 ns for `o.c` on a three-property object. The one cache that exists is for global names (below).
- **Global names are cached per name, not per instruction** (new). Each linked script has one word per name it uses: where the name was last found (a slot of the global object, or of the global lexical environment), valid while a heap-wide *epoch* is unchanged. The epoch changes when any property is removed, any property's attributes change, or a binding is added to an environment record; the slot of a property never changes while the property exists, also across the change to dictionary mode. This needed no shape check and no per-instruction state, and took global reads from 12 to 19 ns to under 3 ns.
- **The position table exists but is not used for messages.** Errors carry no line number and there are no stack traces. `Function.prototype.toString` gives the source text from the function's span.
- **`call`, `apply` and bound functions are done by the machine**, by rearranging the registers of the call in place, not by native functions that call back in. `f.call(...)` in a loop does not nest and costs no machine stack.

### Changes to section 3 (heap and collector)

- **No typed side tables.** Closures, bound functions, environments, argument lists, getter/setter pairs and iterator state are ordinary object records whose first slots are *internal slots* (the shape's root says how many); the collector traces them like properties and needs no code per kind. Only sparse elements have a side table. The cost is 8 bytes per internal slot where a packed payload might have been smaller; the gain is one tracing path and one allocation path.
- **Allocation cannot fail in the signature.** `alloc_*` return a reference, never a `Result`. Growth beyond the cap plus a quarter *poisons* the heap: the allocation returns a dummy record, and the next safepoint, the next exception or the return to the host turns the poison into a termination that script cannot catch. A stale reference (a missing root in native code) does the same with an internal-error termination. So a bug or an exhausted heap stops the script, and neither is undefined behaviour nor a panic.
- **Safepoints are instruction boundaries** of the bytecode loop: backward jumps, calls, and the re-entry of native code into script. Native code needs no explicit safepoint; what it must do is root what it holds across a call into script (the rule in the README). In stress mode the collector runs at the first instruction boundary after every allocation.
- **Roots as built**: the registers below the top of the running frame, each frame's environment, callee, `new.target` and argument list, the pending exception, a shadow stack for native code (`cx.root`, cut back when the native function returns), persistent handles, the symbol registry, every realm (global object, global environment, intrinsics, cached shapes), the scripts that live closures refer to (their names, environment shapes and template objects), and `Host::trace`.
- **Not built**: incremental marking, compaction of the slot store, shrinking of the tables, conversion of a sparse array back to dense, host objects, weak references and finalisation. The threshold is as designed (the larger of 1 MB and what survived).

### Changes to section 4 (objects)

- **Dictionary mode at 32 properties**, not 64: lookups walk the chain, so the chain is kept short until inline caches exist.
- **An array's `length` is not stored**: it is the length of the dense block, or a field of the sparse table. A flag on the record says it is not writable.
- **Function properties are made on first touch**: a closure has no `length`, `name` or `prototype` slots until something reads, writes or enumerates its properties.
- **Sloppy functions have own `caller` and `arguments`** (17.1 allows them for these and only these): `arguments` is null; `caller` is the calling function when that is a sloppy function, else null, worked out from the frames when read. Without them old code that reads `f.caller` would get the TypeError of `Function.prototype`'s accessor.
- **Lazy built-ins are at two levels**: the global object's properties are markers for intrinsic groups, and the methods of a `define_functions` table are markers until read.

### Changes to section 5 (strings)

Property keys are indices of interned strings in the same table as every other string (a record that is marked interned), not ids in a separate name table. `Key` is that index or a symbol's; array indices are a separate `PropKey::Index`.

### Changes to section 6 (scopes and calls)

- **Environments are object records** with a shape that names the bindings, so that `eval` and `with` can look names up in them and a sloppy `eval` can add to them; a function that neither captures nor contains `eval` or `with` still allocates none.
- **The realm's `[[VarNames]]` list is not kept**: the current specification dropped it; global `var` and function declarations are told apart from other global properties by configurability, as the specification now does.
- **Top-level lexical declarations of a function body live in its variable environment**, not in a separate record. The one place the specification needs the separate record (a sloppy `eval` declaring a `var` that clashes with a `let` of the function's top level) is checked explicitly.
- **Frames are 56 bytes** and hold more than the design listed (callee, `new.target`, the argument list for `arguments` and rest parameters, flags, realm).
- Generators, async functions, jobs and modules are not built; nothing in the frame or handler design is known to be in their way. `finally` is compiled as designed.

### Changes to section 8 (embedding)

The entry points are methods of `Cx`, a pair of `&mut Agent` and `&mut dyn Host` made by `agent.cx(&mut host)`, rather than methods of the agent that take the host as a parameter: native functions receive the same `Cx`, so there is one way to call anything. `compile_script(source)` takes no options yet. `Host` has `as_any` and `trace`; module loading and interface tables are not there.

### Done ahead of the plan

Destructuring (all forms, object rest included), `for-of`, spread, the iteration protocol with array and string iterators, tagged templates, `Symbol` with the well-known symbols and `Reflect` were stage 2 items; each was a small addition once the core existed.

### Missing or unverified in stage 1a

- `super` in methods of object literals (it needs the home object, which comes with classes).
- Positions in error messages, stack traces.
- Property inline caches; lazy compilation; compaction.
- The interpreter was not run on real pages or large real programs, only on test262, its own tests, the parser suites' inputs and the four loops.
- The memory figures are the heap's own accounting; process memory was not measured.
- The speed figures were taken on a machine in use, not pinned; the spike's were pinned.
- Stress mode was run over `language`, `annexB/language`, `harness` and five `built-ins` folders (33,441 tests), not the whole suite.

## 15. Stage 1b, RegExp, BigInt and Date as built

Stage 1b (the core standard library) plus `RegExp`, `BigInt` and `Date` landed on 2026-11-27 (`js1-lib-core`), still under `#![forbid(unsafe_code)]`.

**Scores against the plan.** Whole-suite test262 rose from 20,056 / 53,801 (37.28%) to **25,212 / 53,801 (46.86%)**, 47,479 / 103,360 runs (45.94%), with **0 crashes** in 132.2 s (`--threads 4`). Stage 1 as a whole reached **15,428 / 16,067 (96.02%)** (stage 1a **6,736 / 7,341 = 91.76%**, stage 1b **8,692 / 8,726 = 99.61%**, with all 34 remaining stage 1b failures needing stage 2/3/5 features). Stage 4 (`RegExp` and `Date`) reached **3,192 / 3,260 (97.91%)**. `built-ins/BigInt` (77/77), `language/literals/bigint` (59/59), `built-ins/Number` (340/340), `built-ins/Boolean` (51/51), `built-ins/NativeErrors` (94/94) and all global URI/number functions are at 100%; `built-ins/String` is 1,221/1,223 (99.84%), `built-ins/RegExp` 1,875/1,879 (99.79%), `built-ins/Math` 326/327 (99.69%), `built-ins/Date` 602/610 (98.69%, 100% outside `toTemporalInstant`). Parser suites are unchanged (`conformance`: 1983/1983, 1983/1983, 720/729, 663/668; parse-only test262: 53,534/53,801).

**Separate engine crates wired in.** Rather than placing the regular-expression matcher, arbitrary-precision integers, and calendar math inside `crates/js`, three standalone safe-Rust workspace crates are path dependencies:

- `feather-regexp`: compiled `Arc<Regex>` handles live in a GC-swept table on `Heap` referenced from `Kind::RegExp` internal slots; matcher steps (`exec_from(..., &mut budget)`) are charged directly against the agent's instruction budget and deadline.
- `feather-bigint`: heap-allocated `BigRec` entries referenced by NaN-boxed tag `0xFFFD` (index + 16-bit generation, swept by GC), with `LoadBigInt` bytecode and full operator/abstract-operation support (`ToNumeric`, `ToBigInt`, relational and equality ops, arithmetic, shifts, bitwise).
- `feather-date`: pure calendar math, setters, ISO/legacy parsing, and formatting over a `TimeZone` trait. Local time and time-zone offsets come through `Host` hooks (`now_ms`, `local_tz_offset_ms`, `local_tz_name`); the default implementation reads `SystemTime` and, on Windows, queries `HKLM\SYSTEM\CurrentControlSet\Control\TimeZoneInformation` once per process via `reg query` (preserving `#![forbid(unsafe_code)]` in `feather-js`).

**Unicode normalization.** `String.prototype.normalize` (NFC, NFD, NFKC, NFKD) uses own generated tables in `src/unicode_norm.rs` (generated by `tools/gen_unicode_norm.py`).

**Allocation safety in native built-ins.** Every Rust buffer allocated from script-controlled lengths (`RegExp.prototype[@@replace]`, `GetSubstitution`, `RegExp.prototype[@@split]`, `String.prototype.{padStart,padEnd,repeat,replace,replaceAll}`, `Array.prototype.sort`, and `CreateListFromArrayLike`) avoids unbounded `Vec::with_capacity` on untrusted lengths, instead capping initial capacity, checking `max_string_length` and `heap_bytes`, using `try_reserve`, and ticking `cx.tick()?` in loops. This followed an OOM found during full test262 runs where a custom `exec()` returning `{ length: 2 ** 31 }` caused `sym_replace` to pre-allocate 16 GiB outside heap accounting.

**Speed and memory (`bench`).** `int_loop` 18.7 ns (1.06× spike), `float_loop` 22.4 ns (1.24×), `call_loop` 42.4 ns (1.99×), `fib(32)` 31.3 ns (2.16×). Empty agent: 2.7 KB; first realm: +6.1 KB (up from 4.7 KB as lazy global markers were added for `RegExp`, `BigInt`, `Date`, URI functions, etc.); after touching `Object`, `Array`, `String`, `JSON`, `Math`, and errors: +21.8 KB; second realm: +2.4 KB — well below the 100 KB idle-realm target.

**GC stress.** Running `--engine interp-stress --threads 4` across 12,584 tests (24,948 runs) covering all touched built-in directories, `annexB/built-ins`, and `language/literals/{bigint,regexp}` (excluding only the 613 generated 1.1M-codepoint `built-ins/RegExp/property-escapes` loops) produced 0 crashes, 0 rooting/internal errors, and 12,582/12,584 exact matches with normal mode (2 exhaustive 1,048,576-iteration astral UTF-8 tests in `decodeURI`/`decodeURIComponent` hit the per-test deadline under GC-at-every-allocation).

**Remaining gaps after stage 1b + RegExp/BigInt/Date:**

- Stage 2+ features (`class`, `super`, generators, `Proxy`, `Map`, `Set`, `WeakMap`, `WeakSet`, `Iterator` helpers), stage 3 (`Promise`, async, modules, `using`, `Array.fromAsync`), stage 5 (`ArrayBuffer`, typed arrays, `DataView`, `Atomics`), stage 6 (`WeakRef`, `FinalizationRegistry`, `[[IsHTMLDDA]]`), `Temporal` (`Date.prototype.toTemporalInstant`), and `Intl`.
- Lone surrogates passed to `eval()` (6 failing regexp literal tests because `eval` still converts source via UTF-8).
- Non-ISO space-separated date strings with single-digit components (`staging/sm/Date/non-iso.js`, e.g. `new Date("1997-03-08 1:1:1.01")`) in `feather-date`.
- Error source positions / stack traces, property inline caches, lazy compilation, and heap compaction.

## 16. Stage 2 as built: classes, generators, collections, Proxy, Iterator helpers

Stage 2 completed on 2026-11-28 (`J1a`–`J1e`), keeping `#![forbid(unsafe_code)]` across the entire engine.

**Scores against the plan.** Whole-suite test262 rose from 25,212 / 53,801 (46.86%) to **34,057 / 53,801 (63.30%)**, 64,924 / 103,360 runs (62.81%), with **0 crashes** and **0 regressions** against `interp.stage1b.txt` (**+8,845 net progressions**). Stage 2 reached **11,618 / 11,622 (99.97%)** — every single non-stage-3 test passes (the only 4 remaining require `async functions` or `Promise`). Stage 1 rose to **15,990 / 16,067 (99.52%)** (1a **7,281 / 7,341 = 99.18%**, 1b **8,709 / 8,726 = 99.81%**; all 77 remaining require `async functions`, `Promise`, or `ArrayBuffer`/`TypedArray`/`DataView`). Stage 4 rose to **3,252 / 3,260 (99.75%)** (`built-ins/RegExp` 1,879 / 1,879 = 100.00%). Stage 6 rose to **1,242 / 1,591 (78.06%)** via SpiderMonkey's `staging/sm/` tests. Parser suites remain unchanged (`conformance`: 1983/1983, 1983/1983, 720/729, 663/668, 1947/1983; parse-only test262: 53,534/53,801).

**What was added (and where it fits the heap/VM):**

- **Classes & `super` (`J1a`):** class declarations and expressions, `extends` (including `null` and built-in subclassing), `super()` and `super.prop`/`super[k]` (also in object-literal methods via home objects), derived-constructor `this` TDZ and cross-realm error semantics (`[[Call]]` throws in callee realm; `[[Construct]]` return/uninit checks throw in caller realm), public and private instance/static fields, private methods and accessors, `#x in obj`, static blocks, computed keys, and `Function.prototype.toString`. Private names use unique `Kind::PrivateName` heap identities stored in `Kind::PrivateEnv` chains and a GC-traced `private_elements` side map on `Heap` (never string properties).
- **Generators (`J1b`):** `GeneratorFunction`, `%GeneratorFunction.prototype%`, `%GeneratorPrototype%` (`next`, `return`, `throw`), `yield` and full `yield*` delegation. Suspended generator frames live in `Heap::generators` (`Kind::Generator` slot 0 holds the side-table id) and are traced by the mark-and-sweep collector while `SuspendedStart`/`SuspendedYield` and freed on completion or sweep.
- **Collections (`J1c`):** `Map`, `Set`, `WeakMap`, `WeakSet`, their iterators (`Kind::MapIterator`, `Kind::SetIterator`), `Map.groupBy`, ES2026 `getOrInsert`/`getOrInsertComputed`, and ES2025 Set methods (`union`, `intersection`, `difference`, `symmetricDifference`, `isSubsetOf`, `isSupersetOf`, `isDisjointFrom`). Insertion-order tables with tombstone compaction keep live iterators consistent across deletes and additions; `WeakMap`/`WeakSet` use fixpoint ephemeron marking in `src/heap/gc.rs` and support both object and non-registered symbol keys.
- **Proxy & Reflect (`J1d`):** `Kind::Proxy` (`[[ProxyTarget]]`, `[[ProxyHandler]]` slots; `F_K1`/`F_K2` for callable/constructible) wired through the existing exotic dispatch in `src/vm/object.rs`, `src/vm/interp.rs`, and `src/vm/proxy.rs`, enforcing every specification invariant across all 13 traps, `Proxy.revocable`, revoked-proxy `TypeError`s, and iterative `Array.isArray` unwrapping.
- **Iterator Helpers & Stage 2 Cleanup (`J1e`):** `src/builtins/iterator.rs` adds the abstract subclassable `Iterator` constructor, `Iterator.from` (`Kind::WrapForValidIterator` / `%WrapForValidIteratorPrototype%`), ES2026 `Iterator.concat`, `Iterator.prototype.{constructor, [Symbol.toStringTag]}` (`SetterThatIgnoresPrototypeProperties`), lazy `%IteratorHelperPrototype%` methods (`map`, `filter`, `take`, `drop`, `flatMap` using 7 GC-traced internal slots on `Kind::IteratorHelper` with zero side tables), and eager consumers (`reduce`, `toArray`, `forEach`, `some`, `every`, `find`), all guarded with `cx.tick()?` and heap caps against hostile infinite iterators. Also fixed `Array.prototype.reverse` sparse no-op deletion, cross-realm class constructor errors, direct `eval(...spread)`, and dynamic `var` destructuring resolution order inside `with`.

**Speed and memory (`bench`, best of 4 unpinned runs).** `int_loop` 18.7 ns (1.06× spike, 0.0% vs stage 1b), `float_loop` 23.0 ns (1.27×, +2.7%), `call_loop` 46.3 ns (2.17×, +9.2%), `fib(32)` 33.9 ns (2.34×, +8.3%) — all within the 10% budget. Empty agent: 3.3 KB (`3,386 bytes`); first realm: +6.3 KB (`+6,425 bytes`); after touching `Object`, `Array`, `String`, `JSON`, `Math`, and errors: +21.8 KB (`+22,373 bytes`); second realm: +2.4 KB (`+2,480 bytes`).

**GC stress.** Running `--engine interp-stress --threads 2` over `built-ins/Iterator` (684 tests / 1,368 runs) and touched non-Iterator directories produced 0 crashes, 0 rooting/internal errors, and exact parity with normal mode (472/684 in `built-ins/Iterator`, 449/449 of stage 2).

**Next (Stage 3 / `J2`):** `Promise` and the agent microtask job queue, async functions / async generators / `for await...of`, ES modules (`import`/`export`/`import()`/`import.meta` with cyclic linking and top-level `await`), `AggregateError`, `Array.fromAsync`, and explicit resource management (`using` / `DisposableStack` / `AsyncDisposableStack` / `SuppressedError` / `Iterator.prototype[Symbol.dispose]`).

## 17. Stage 3, first part, as built: Promise, the job queue, async functions

Built on 2026-11-29 (`J2a`). Whole-suite test262 rose from 34,057 to **35,418 / 53,801 (65.83%)**, 67,519 / 103,360 runs, **0 crashes**, **0 regressions** against `interp.baseline-j2a.status.txt` (+1,361). Stage 2 is now complete (11,622 / 11,622) and stage 3 rose from 1,295 to 2,614 / 8,192.

- **Promise** (`src/builtins/promise.rs`): a `Kind::Promise` record with five slots (state, result, reaction list, is-handled, the already-resolved flag of the engine's own capability). `NewPromiseCapability(%Promise%)` is not observable, so for the realm's own `%Promise%` no resolving functions are made; they are made on demand, sharing the promise's flag, when script must see them (`withResolvers`, the combinators). A reaction is five values in the list: capability (promise, resolve, reject) and the two handlers. `Promise.try` follows the 2026 amendment: a promise of the receiver's type returned by the callback is passed through.
- **Jobs** (`src/vm/jobs.rs`): one `VecDeque` per agent; every queued value is a collector root, each job is charged 64 bytes against the heap limit and one budget unit, a termination empties the queue. The host drains it with `Cx::run_jobs` (or `run_next_job`); an exception no job handles comes back as a `Failure` and leaves the other jobs queued. `examples/js.rs` and the test262 harness drain it after every script.
- **Async functions**: compiled like ordinary functions with three instructions more. `AsyncStart` (the first instruction) makes the function's promise and a `Kind::Generator` record for its frame, kept in a register the compiler reserves; the whole body is covered by one last handler whose target is `AsyncReturn` with "reject", so parameter errors and uncaught exceptions reject the promise; every return (also through `finally`) is `AsyncReturn` with "resolve". `Await` resolves the operand with `PromiseResolve(%Promise%, v)`, registers the frame record itself as both handlers of the reactions (no closure is made), saves the register window into the record exactly as `yield` does, pops the frame and hands the promise to the caller. The reaction job finds a frame record as its handler and resumes it with `resume_async` (the generator resume path, without the generator stack). The first part of an async body runs in the caller's loop, and every later part starts from the job loop, so no chain of async calls or awaits uses machine stack: 5,000 nested awaiting calls run in a debug build.
- **`AggregateError`**, **`AsyncFunction`**, **`%AsyncIteratorPrototype%`** and **`%AsyncFromSyncIteratorPrototype%`** (`next`/`return`/`throw` and AsyncFromSyncIteratorContinuation, `Kind::AsyncFromSyncIterator`).
- **`Array.fromAsync`** (`src/builtins/array_async.rs`) is a self-hosted async function compiled once per realm on first use and kept as the intrinsic `ArrayFromAsyncBody`. It reads no global and no property of its own: every abstract operation comes from one native helper passed to it, so script cannot change what it does, and the function itself is never visible.
- **GC stress**: the promise, async and `Array.fromAsync` directories score the same under `--engine interp-stress` as normally (1,151 / 1,247 tests), with no rooting or internal error.

Not done here: async generators, `for await`, modules, `using` and the disposable stacks (all in section 18), `Promise.allKeyed`/`allSettledKeyed` (the await-dictionary proposal, 87 tests), unhandled-rejection tracking.

## 18. Stage 3, second part, as built: async generators, `for await`, modules, `using`

Built on 2026-11-29 (`J2b`). Whole-suite test262 rose from 35,418 to **41,103 / 53,801 (76.40%)**, **0 crashes**, **0 regressions** against `interp.baseline-j2b.status.txt` (+5,685). Stage 3 rose from 2,614 to **8,191 / 8,192 (99.99%; the one left needs `ArrayBuffer`)**.

- **Async generators** (`src/builtins/async_generator.rs`): a `Kind::Generator` object with three slots (side-table id, request queue, `[[AsyncGeneratorState]]`); `GeneratorData::async_gen` marks it. The queue is an internal list of `[kind, value, promise]` triples; `next`/`return`/`throw` enqueue and resume per 27.6.3 (AsyncGeneratorEnqueue, AsyncGeneratorResumeNext as a loop, AsyncGeneratorAwaitReturn with two small native closures). The compiler puts `GeneratorStart` after the parameters (whose errors are thrown to the caller) and covers the body with one handler whose target is `AsyncGenReturn`; `yield` awaits its operand, then `AsyncGenYield` completes the head request and either suspends or goes on with the next queued request (a `return` request leaves through the enclosing `finally` blocks). `yield*` is a loop of `AsyncYieldStar` steps around an `Await` (15.5.5 with generatorKind async). `AsyncGeneratorFunction`, `%AsyncGeneratorFunction.prototype%`, `%AsyncGeneratorPrototype%`.
- **`for await`**: `GetIterator` with the async hint (through `%AsyncFromSyncIteratorPrototype%` for sync iterables), then `AsyncIterCall` / `Await` / `IterResult` per step; AsyncIteratorClose is `AsyncIterClose` + `Await` + `RequireObject` on normal exits and is ignored on throw exits.
- **Explicit resource management** (`src/builtins/disposable.rs`): a dispose capability is an internal list `[flags, (value, hint, method)*]`. A block, function body, static block, module body or `for` head with `using`/`await using` is compiled as a protected region with a `finally`-like tail: `NewDisposeStack`, `AddDisposable` at each declaration, then `DisposeSync`, or for `await using` a loop of `DisposeStep` / `Await` / `DisposeMerge` (a rejected await becomes the completion, suppressing the earlier one in a `SuppressedError`). `for (using x of ...)` gets a fresh capability per iteration. `DisposableStack`, `AsyncDisposableStack` (its `disposeAsync` self-hosted like `Array.fromAsync`), `SuppressedError`, `%IteratorPrototype%[@@dispose]`, `%AsyncIteratorPrototype%[@@asyncDispose]`.
- **Modules** (`src/vm/module.rs`): `compile_module` compiles a module's top level as an async function body (for top-level `await`) whose environment the machine makes when the module record is created; every top-level binding and every import lives in it. Linking runs the body up to `ModuleInit`, which has made the functions (InitializeEnvironment), and saves the frame in its async record; evaluation resumes it, and the promise of that body says how it ended (settled at once without top-level `await`). Link, Evaluate (with `[[AsyncEvaluation]]`, `[[PendingAsyncDependencies]]`, `[[AsyncParentModules]]`, AsyncModuleExecutionFulfilled/Rejected, GatherAvailableAncestors), ResolveExport and GetExportedNames are loops with their own stacks, never recursion. An import binding's slot holds an internal list `[env, slot]` naming the exporter's binding; `ImportDeref` reads through it (ReferenceError while uninitialised), so bindings are live. A namespace object is a `Proxy` of a non-extensible `Kind::Namespace` object that has each export name as a writable, non-configurable property and `@@toStringTag`; four native traps (`get`, `getOwnPropertyDescriptor`, `defineProperty`, `set`) read the bindings live, and the target answers everything else with the semantics 10.4.6 asks for. `import.meta` is made on first use (plus `Host::import_meta_properties`); `import()` checks its arguments at once and loads, links and evaluates in a job. JSON modules (`with { type: 'json' }`) are synthetic modules with one `default` binding. The rejection order follows the current specification (a module's capability before its parents').
- **Host hooks** (default methods of `Host`, so existing hosts compile unchanged): `resolve_module(referrer, specifier) -> Result<key, message>`, `fetch_module(key) -> Result<source, message>`, `import_meta_properties(key)`. The embedder runs a module with `compile_module`, `Cx::load_module(key, &script, realm)` (load the graph and link: resolution-phase errors), `Cx::evaluate_module(id)` (a promise) and `Cx::run_jobs`; `Cx::module_namespace` and `Cx::promise_settled` help. `examples/js.rs --module` and the test262 harness (`[module]` tests, files resolved relative to the importing file) use exactly this.
- **GC stress**: `--engine interp-stress --threads 2` over the 18 touched directories (`built-ins/{AsyncGeneratorPrototype,AsyncGeneratorFunction,AsyncFromSyncIteratorPrototype,AsyncIteratorPrototype,DisposableStack,AsyncDisposableStack,SuppressedError,Array/fromAsync}`, `language/{statements,expressions}/async-generator`, `language/statements/{for-await-of,using,await-using}`, `language/{module-code,import,export}`, `language/expressions/{dynamic-import,import.meta}`) passes exactly the tests normal mode passes (4,266 / 4,530, 7,703 / 8,110 runs), 0 crashes, no rooting or internal error. `tests/interp.rs` runs a module graph (a cycle, live bindings, a namespace, a JSON module, `import.meta`, top-level `await`, `import()`) from an in-memory host, normally and under stress.

Not done: `Promise.allKeyed`/`allSettledKeyed` and `import defer`/`import source`/text and bytes imports (proposals that test262 tags but that are not stage 3 in `stages.py`), unhandled-rejection tracking.

## 19. Stage 5 as built: `ArrayBuffer`, typed arrays, `DataView`, `Atomics`

Built on 2026-11-29 (`J3`). Whole-suite test262 rose from 41,103 to **44,807 / 53,801 (83.28%)**, 85,559 / 103,360 runs, **0 crashes**, **0 regressions** against `interp.baseline-j3.status.txt` (+3,704). Stage 5 rose from 332 to **3,856 / 3,968 (97.18%)**; the 112 left all start other agents with `$262.agent`. Stages 1, 2 and 3 are now at 100% (their last tests needed a buffer).

```sh
bash target/cargo-locked.sh run -p feather-js --release --example test262 --target-dir target/js -j 2 -- --engine interp --threads 2 --compare target/js/test262/interp.baseline-j3.status.txt
python -I crates/js/tools/score.py conformance/test262 target/js/test262/interp.status.txt
bash target/cargo-locked.sh run -p feather-js --release --example test262 --target-dir target/js -j 2 -- --engine interp-stress --threads 2 built-ins/TypedArray built-ins/TypedArrayConstructors built-ins/ArrayBuffer built-ins/DataView built-ins/Atomics built-ins/SharedArrayBuffer built-ins/Uint8Array built-ins/ArrayIteratorPrototype built-ins/Math/f16round
```

- **Memory.** A buffer is a `Kind::ArrayBuffer` object with one internal slot (24 bytes: the 16-byte record and one slot) naming a `BufferData` in a side table of the heap (`src/heap/buffer.rs`: the bytes as one `Vec<u8>`, `[[ArrayBufferMaxByteLength]]`, the detached flag; 48 bytes charged), plus the bytes themselves. All of it counts against the heap limit and `Heap::bytes()`; the collector frees the bytes with the object. A buffer the limit cannot hold is a `RangeError` (CreateByteDataBlock), never a termination, and a `maxByteLength` larger than the heap limit is refused the same way, so no allocation is ever larger than the limit allows. `transfer` moves the `Vec` to the new buffer without copying. A typed array or data view (`Kind::TypedArray`, `Kind::DataView`) is **48 bytes**: the record and four slots (the buffer object, the element type with a length-tracking bit, the byte offset, the length or byte length). No element is boxed: a read decodes the bytes (`from_le_bytes`/`to_le_bytes` per element, `src/vm/typed.rs`) into a number or a BigInt only when the script asks for it.
- **Integer-indexed exotic objects** (10.4.5): `src/vm/object.rs` dispatches `[[GetOwnProperty]]`, `[[HasProperty]]`, `[[DefineOwnProperty]]`, `[[Get]]`, `[[Set]]` (including the receiver rules of TypedArraySetElement), `[[Delete]]`, `[[OwnPropertyKeys]]` and `[[PreventExtensions]]` (IsTypedArrayFixedLength) on `Kind::TypedArray` for every key that is a CanonicalNumericIndexString (rejected after one look at the first character for ordinary names). The interpreter's `GetIndex`/`PutIndex` go straight to the bytes for an integer key on a typed array (a number, or a BigInt for the BigInt types; anything else takes the general path, which converts first and then checks the index, as the specification orders it). IsValidIntegerIndex and the length are recomputed from the buffer on every access, so length-tracking views follow `resize` and an out-of-bounds or detached view reads as length 0.
- **Library** (`src/builtins/{array_buffer,typed_array,atomics}.rs`): `ArrayBuffer` and `SharedArrayBuffer` (`resize`/`grow`, `slice` with species, `transfer`, `transferToFixedLength`, getters); `%TypedArray%` and the twelve constructors (from a length, an array-like, an iterable, another typed array with content-type checks, a buffer with offset and length); construction from an iterable that is a dense, hole-free array of numbers or BigInts iterated by the original `Array.prototype.values` and `%ArrayIteratorPrototype%.next` (kept as the `ArrayIteratorNext` intrinsic) copies the elements without making an iterator result per element, which is unobservable. More generally, `Cx::iterator_step` (used by every native consumer of an iterator) runs one step of an array iterator directly when its `next` is the original one, without a result object (`array::array_iterator_step`), every prototype method following the current text (re-validating after each user callback: `copyWithin`, `fill`, `set`, `slice`, `sort` and the others re-read the length and cut their work to what is still in bounds); `sort` with a comparator is a stable bottom-up merge sort over a list of values, without one a numeric order with NaN last and -0 before +0. `DataView` with all 22 getters and setters (`Float16` and `BigInt64`/`BigUint64` included). `Float16` conversion rounds once from the `f64`, ties to even (`f64_to_f16`), and `Math.f16round` shares it. `Uint8Array.fromBase64`/`fromHex`, `toBase64`/`toHex`, `setFromBase64`/`setFromHex` follow the proposal's decoding algorithm (alphabets, `lastChunkHandling`, the partial-write rules).
- **Atomics**, single-threaded: the read-modify-write operations act on the bytes directly (nothing can run between the read and the write). `Atomics.wait` validates, then answers `"not-equal"` or `"timed-out"` at once (blocking forever would hang the only thread), and throws where the agent cannot block (`Agent::set_can_block`, false by default; the test262 harness sets it per test from `CanBlockIsFalse`). `waitAsync` returns `{async: false}` for a mismatch or a zero timeout, otherwise a promise that a waiter list on the agent holds (a GC root) and `Atomics.notify` resolves with `"ok"`; `notify` returns how many it woke (0 on a non-shared buffer). Timeouts of `waitAsync` promises are never fired, because the engine has no timer; that is the host's.
- **Harness**: `$262.detachArrayBuffer` detaches (DetachArrayBuffer, also `Cx::detach_array_buffer` for embedders; `Cx::is_array_buffer`, `Cx::buffer_bytes` read a buffer).
- **A compiler bug found on the way**: `a = f(a)` and `var a = f(a)`, where `a` is a register variable on top of the register stack (typically the last parameter), wrote the callee `f` into `a`'s register before the arguments read `a`. Calls, member and index expressions and `new` no longer count as writing their destination last (`writes_last`), so the value goes through a temporary. (WPT's `testharness.js` has `message = sanitize_unpaired_surrogates(message)` in `AssertionError`: before the fix a failing assertion inside `assert_throws_js(TypeError, ...)` threw a `TypeError` instead, so a few WPT subtests passed by accident and now fail honestly.)
- **GC stress**: `--engine interp-stress --threads 2` over the nine directories above passes exactly the tests normal mode passes, 0 crashes. `tests/interp.rs::typed_arrays_buffers_and_views` runs a set of buffer, view, conversion, base64 and Atomics programs normally and under stress, checks that a buffer over the heap limit is a `RangeError`, the `a = f(a)` cases, and that 200 dead 128 KiB buffers are freed by a collection.

Not done: immutable buffers (`transferToImmutable`, `sliceToImmutable`, `immutable`; stage 9 in `stages.py`), `$262.agent` and real cross-thread `Atomics.wait`/`notify` (no threads), timeouts on `waitAsync` promises.

## 20. J4 as built: memory first (lazy compilation, compaction), weak references, stacks

Built on 2026-11-30 (`J4`). The owner's goal is a small engine, and the measurement said where the memory was: in the viewer, the JS runtime held 16.8 of 50.5 MB idle on bbc-news, mostly compiled code (memreg: 3.0 MB of source became 15.9 MB kept).

- **Lazy function compilation** (`bytecode::ScriptCode`, `compile::compile_lazily`). `compile_script` and `compile_module` still parse the whole script, run the scope analysis and compile every function once, so every early error is reported at compile time exactly as before and every function's *head* is fixed: flags, parameter count, `length`, name, source span and number of scopes (`FunctionHead`, 28 bytes), and the script's name table is complete. Then only the top-level body is kept. Every other body is a `OnceLock<Box<FunctionCode>>`, made the first time the machine needs it (`ScriptCode::function`: a call, a generator resume, an exception handler, a template or regexp site). Making a body parses and analyses the source again (both deterministic), seeds the name table and the name hints and spans from the heads, compiles that one unit and checks that it came out with the same head and added no name; anything else (a bug) gives a body that stops the script with an internal error rather than running wrong code. The parsed script and analysis are kept for the next body (behind a `Mutex`, since a `Script` is shared between agents) and dropped when the host's piece of work ends (`Cx::finish` at depth 0: a script run, a task, a job), after two collections without use, at a host `Cx::collect`, or at `Agent::release_compile_state`: that state is large (47.7 MB for the 3.2 MB of the saved pages' scripts, 15 bytes per source byte), so it must never be what an idle page holds. The third time a script has to be parsed again, all its remaining bodies are made while the state is there, so a script is parsed at most four times in all and never keeps more than eager compilation did. Creating a closure, `length`, `name`, `toString` and constructor checks read the head and never compile. Deep nesting follows `compile_program`: inline with a stack check, then a 256 MiB thread. `eval` code and `Function()` bodies stay eager. Per-agent environment-shape caches became one flat table (`LinkedScript::env_shapes`, indexed through `ScriptCode::scope_base`), so a script costs nothing per uncompiled function there.
- **Compact tables**: every kept body is `shrink_to_fit` (capacity was 40% over the length for bytecode), and the `(pc, source offset)` table is packed as LEB128 varints of the pc step and the zigzag offset step (`encode_positions`, about 2.5 bytes a pair instead of 8).
- **Collector**: the slot store is compacted when at least half of it (and 32 KiB) is free: blocks slide down in address order, oversized dense element blocks are cut to their class, the free lists are rebuilt and the vector's capacity given back (`Heap::compact_slots`). Object, string and shape tables cut their dead tail and reuse the lowest free ids first, so the tail can be cut next time (`trim_objects`, `StringTable::trim`, `ShapeTable::sweep`). A sparse array that became dense enough (half full, at most 2^18, default attributes) goes back to a dense block at a collection (`densify_sparse`); `new Array(n)` with `n <= 2^18` is a dense block of holes rather than a sparse table. The trace allocates nothing once its scratch buffers have grown (dictionary keys, sparse values and private elements go through reused vectors). A register file grown by deep recursion is cut back after a collection. `Cx::gc_time`, `GcStats::pause_ns`, `Cx::heap_peak_bytes`, `Cx::heap_report` measure it.
- **Lookup cache**: `ShapeTable::lookup` keeps a 1024-entry direct-mapped cache of (transition shape, key) to slot and attributes, hits and misses (16 KiB per agent). Transition shapes never change while they live, so the only invalidation is emptying the cache when a sweep frees a shape; dictionaries are not cached.
- **`WeakRef` and `FinalizationRegistry`** (26.1, 26.2; `heap/weak.rs`, `builtins/weak_ref.rs`): side tables the trace does not follow. After marking, a `WeakRef` whose target is unmarked is emptied; a registry's cell whose target died moves its held value to the registry's pending list, and the collection queues a `JobKind::Cleanup` job (9.10.4.1 HostEnqueueFinalizationRegistryCleanupJob) on the agent's job queue that calls the callback for each. Held values are strong while the registry lives, targets and tokens weak (dead tokens are forgotten). `[[KeptAlive]]` is a list of the agent cleared when the host's work ends (`Cx::finish` at depth 0).
- **`Error.prototype.stack`**: an error records the innermost 10 frames (script, function, pc; 12 bytes each, in a side table keyed by the object, which keeps those scripts alive) when it is made; the getter formats V8's text, `Name: message` then `    at name (file:line:column)` lines, with the offset from the packed position table and the line and UTF-16 column counted in the source. `Script::set_file_name` names a script (the `js` example names its files; `<anonymous>` otherwise).

Measured (`bench`, `bench page`, the window with `FEATHER_MEM_REPORT=1` and `tools/memory-baseline.ps1 -Runs 3`; "before" is the tree when J4 started, `target/js/bench-before-j4.exe`):

| | before | after |
| --- | ---: | ---: |
| saved pages' scripts (57 files, 3,194 KB of source) kept after compiling | 16,563 KB (5.18 per source byte) | **5,141 KB** (1.61) |
| the same with every body made | 16,563 KB | 13,727 KB (4.30; `shrink_to_fit`, packed positions) |
| compiling them | 155 to 188 ms | 124 to 146 ms |
| bbc-news in the window, idle private bytes (median of 3) | 46.6 MB (`FEATHER_JS_EAGER=1`, same build) | **40.0 MB** |
| bbc-news script runtime given back when freed | 16.1 MB | **8.7 MB** |
| wikipedia-article / wikipedia-table, idle private bytes | 32.7 / 43.4 MB (eager) | 32.8 / 43.2 MB |
| heap after the `retained` test's last collection (35 KB live) | 59,584 KB | **12,550 KB** |
| churn of 3M objects: total pause, longest | 437 ms, 3.45 ms | 288 to 463 ms, 1.35 to 5.2 ms (a loaded machine) |
| array element (`new Array(n)` filled) | not counted (sparse) | 10.5 bytes |
| `prop_get` / `construct` / `call_loop` / `fib` | 50.0 / 393 / 51.9 / 35.0 ns | 47.9 / 350 / 43.8 / 33.2 ns |

The wikipedia pages scripts mostly run their code, so lazy compilation saves little there; their rise over memreg's 25.5 / 33.1 MB is the runtime running more of them now (10 scripts, 760 wrappers, 260 listeners against 7, 33 and 2), the same with eager compilation.

test262: **44,889 / 53,801** (+82: `WeakRef`, `FinalizationRegistry` 76/76, `Error.prototype.stack`), 0 regressions against `interp.baseline-j4.status.txt`, 0 crashes. GC stress over `built-ins/{WeakRef,FinalizationRegistry,Error,Function/prototype/toString}` and `language/{statements/class/elements,expressions/arrow-function,statements/generators,expressions/async-function,statements/function}` matches normal mode exactly.

Not done: per-site inline caches (property get/set/call on shapes; the global lookup cache is the stand-in), incremental marking (the longest pause measured is 7.7 ms, on the synthetic page), a movable object-record table (nearly all of the 12.5 MB retained above is the record table's high-water mark: records never move, and the live ones sit at its end), fast paths for dense `indexOf`/`splice`, and writing into holes of a sparse array before the next collection densifies it.

## 21. J5b as built: local time, ECMA-402 `Intl` over feather-icu, `Temporal`

Built on 2026-11-30 (`J5b`). Three parts. Each has its own module, and the FFI lives only in `feather-icu` (feather-js stays `#![forbid(unsafe_code)]`).

- **Local time and time zones** (`builtins/timezone.rs`). `Date` local time comes from the host's IANA zone through `feather_icu::TimeZone`. `FEATHER_TZ` names another zone, and `FEATHER_TZ=UTC` makes local time UTC, so test runs are reproducible. Zone identifiers are matched case-insensitively against ICU's list. That list drops `Etc/Unknown`, the Java-style three-letter ids, and `SystemV/`. CLDR's frozen names are mapped to IANA's (`Asia/Calcutta` to `Asia/Kolkata`), and every UTC alias becomes `UTC`. Temporal's transitions use `TimeZone::offset_transition_ms`.
- **`Intl`** (`builtins/intl/`, one file per service). Each service object is a `Kind::Intl` object whose slot 0 indexes `Heap::intl`, a `Box<dyn Any>` holding the resolved options and the ICU handles. `free_object` drops that box, so the collector frees the handles together with the object; locale data stays ICU's. Locale identifiers are handled in feather-js (`locale_id.rs`, UTS 35 canonicalization), using ICU's own `metadata`, `likelySubtags` and `keyTypeData` tables read through `resource_pairs`, so no data is copied in. ResolveLocale, the option getters and SetNumberFormatDigitOptions follow the spec text (`mod.rs`, `number_format.rs`). NumberFormat v3 builds ICU number skeletons and formats exact decimals from strings (`format_decimal_raw`). DateTimeFormat builds a skeleton and gets its pattern from `udatpg`. `hour12`/`hourCycle` rewrite the hour letters, and `formatRange` uses `udtitvfmt`. Every `formatToParts` maps ICU's field positions to parts. DurationFormat follows the spec's PartitionDurationFormatPattern on top of NumberFormat and ListFormat. Formatters made without locales or options (`toLocaleString`, `localeCompare`) are cached once per process. `Intl.DateTimeFormat` formats Temporal objects: a plain type's wall-clock time is given to ICU as UTC, and an Instant or ZonedDateTime its exact time in the format's zone or its own. Every Temporal `toLocaleString` goes through it, and `Duration`'s goes through DurationFormat.
- **`Temporal`** (`builtins/temporal/`, about 6.5k lines, ISO 8601 calendar only). Every Temporal value is a `Kind::Temporal` object whose slots hold its fields as numbers (a ZonedDateTime also holds its zone id). The conversions return Rust records, so no Temporal object is held while script runs. Exact times are `i128` nanoseconds. Parsing (`parse.rs`), rounding and differences (`round.rs`) and zone disambiguation (`zone.rs`) follow the current proposal text, including the recent fixes that test262 already checks: rounding past a short month's end, a zero calendar duration's origin, midnight repeated by a transition, and `total()` rounded exactly.

test262 went from **44,889 to 51,066 of 53,801** (94.92%), with 0 regressions against `interp.baseline-j5b.status.txt` and 0 crashes. Stage 7 is **4,629 / 4,629** (`built-ins/Temporal` 4,616 / 4,616) and stage 8 is **1,341 / 1,663**. `intl402` went from 25 to **1,575 / 3,394**. Without `intl402/Temporal`, which needs non-ISO calendars, it is 1,314 / 1,354. Under `interp-stress`, `intl402` scores the same, except one quadratic test over every zone pair that runs out of budget. feather-date's Node differential is unchanged: 45,942 / 46,028.

What is left, and why:
- **ICU 72 data age.** Windows' `icu.dll` is CLDR 42, so a few results differ from what test262 expects: `und-150` and `hy-arevmda` likely subtags, en-IN compact `1T`, the `gara` digits, the `LSM` currency name, the `islamic-civil` eras and Polish grouping in relative times. The Windows data also lacks `Asia/Urumqi` and `Asia/Kashgar`. Its skeleton patterns put U+202F before the day period where its style patterns put a space, which three tests that compare the two notice.
- **Non-ISO calendars in Temporal** (`chinese`, `hebrew`, `islamic-*`, `japanese`, `gregory` and the rest: most of the 1,779 failing `intl402/Temporal` tests), plus formatting Temporal values outside `Date`'s range.
- `PluralRules.prototype.selectRange` takes the end's category instead of CLDR's plural ranges. `Intl.Locale.prototype.getWeekInfo` gives `firstDay` and `weekend` only.

Commands (from `engine/`, every cargo command through the build-slot lock):

```text
bash target/cargo-locked.sh build -p feather-js --release --example test262 --example js --target-dir target/js -j 2
cp target/js/release/examples/test262.exe target/js/t262-intl.exe
./target/js/t262-intl.exe --engine interp --threads 2 --compare target/js/test262/interp.baseline-j5b.status.txt
./target/js/t262-intl.exe --engine interp --threads 2 intl402 built-ins/Temporal
./target/js/t262-intl.exe --engine interp-stress --threads 2 intl402
python -I crates/js/tools/score.py conformance/test262 target/js/test262/interp.status.txt
bash target/cargo-locked.sh test -p feather-icu --target-dir target/js -j 2 -- --test-threads=2
```

## 22. J6 as built: record tables that shrink, inline caches, incremental marking

Built on 2026-11-30 (`J6`). Four parts and some host hooks. "Before" is the tree when J6 started (`target/js/bench-before-j6.exe`).

- **Record tables that give memory back** (`heap/objtable.rs`). Object and string records never move: an `ObjRef` or `StrRef` is an index plus a generation. Until J6 a table was a `Vec` that could only lose its free tail, so one live record near the end kept the whole high-water mark (12.5 MB after the `retained` test). Now `Table<T, P>` is a flat `Vec` until a sweep finds at least 256 KiB and a quarter of the table in pages with no live record (256 objects or 128 strings a page). Then it becomes a directory of boxed pages, and those empty pages are dropped. An absent page keeps only its next generation, so a stale reference to it still fails the generation check. Allocation fills the lowest free records first. When the free list is empty it makes the lowest absent page present again. When no page is absent, the table goes back to one `Vec`. A sweep lets go only of the empty pages above where allocation reached since the last collection, keeping an eighth of the used pages spare. A collection the host asks for (`Cx::collect`) lets go of every empty page. This rule keeps a program that frees and allocates the same amount every cycle from paging each cycle; a first version did that and made `closures` 40% slower. The heap's byte count now uses capacity: records present, the page directory, sparse-table entries, error stacks and weak tables.
- **Inline caches** (`vm/ic.rs`). Every `GetField`/`SetField` site has two ways of four words, kept in a per-function table beside the code. The table is made only after the function's sites have missed 8 times, so code that runs once pays nothing. It lives in `LinkedScript::ics`, per agent; `Script` is shared between agents and stays immutable. A frame looks its table up at its first property access. An entry holds:
  - the receiver's shape;
  - its kind and slot;
  - where the property is: own, a prototype by index, or a transition that adds it;
  - the holder's shape or the shape after the transition.

  Transition shapes are immutable, so a shape match proves the slot. What a shape id cannot show is covered by `ShapeTable::ic_epoch`, kept in word 0 of every table. The epoch is bumped:
  - when a sweep frees a shape;
  - when a dictionary shape loses a property or changes attributes;
  - on any `[[SetPrototypeOf]]`;
  - when an accessor or read-only property is added to an object that is some shape's prototype (`ShapeTable::protos`).

  A store is cached only if it was a plain data write and the receiver has no setter or read-only property on its chain (64 links). Proxies, typed arrays, environments, namespaces, lazily-built objects, array `length` and accessors always take the slow path. Global lookups keep their per-script name cache (`GlobalCache`).
- **Incremental marking** (`heap/gc.rs`, `vm/mod.rs`, "incremental marking"). A heap whose threshold is at least 4 MiB is marked in slices of about 200,000 slots (about a millisecond). The program runs between slices and may allocate 256 KiB before the next one. Marking uses a Dijkstra insertion barrier, and new records start unmarked. The barrier hooks are:
  - `SlotStore::set` (every slot store) records the stored value;
  - `Heap::shade` covers maps, sets, private elements and registries;
  - `retrace` re-traces an already-traced object whose elements change through a borrowed slice;
  - `shade_shape`/`shade_key` cover shape changes;
  - `shade_generator` covers saved frames.

  The barrier bodies are out of line, so a store costs one flag test. The last slice is one pause. It marks the roots again, plus the templates and environment shapes of marked scripts and realms, traces to the fixpoint, then handles ephemerons, the host's weak tables, weak refs and the sweep. A cycle is finished at once if the program allocates more than the heap held when it began, or if the heap passes half its limit, so the heap cannot run away. `Cx::collect_slice` lets a host's idle event loop advance a cycle. `Agent::set_incremental_gc(false)` turns slicing off. `Agent::set_gc_stress_incremental(true)` (`--engine interp-istress`) runs every stress collection as a 16-slot slice, which finds a missing barrier on the first run. That mode found one: realms reached during marking were not rescanned at the end.
- **Dense array shortcuts** (`builtins/array.rs`). `push`, `pop`, `indexOf`, `includes` and `splice` work on the element block directly for an extensible `Array` with a writable length, no sparse part, and only ordinary objects or arrays with no indexed elements on its chain. Everything else (holes reaching the prototype, frozen arrays, species, array-likes) takes the specification's steps.
- **Host hooks**, all additive:
  - `Host::ensure_can_compile_strings(realm, parameters, body, direct)` is HostEnsureCanCompileStrings, asked before `eval` and the four function constructors. `Err(message)` becomes an `EvalError`, so CSP without 'unsafe-eval' needs no script wrapper.
  - `Cx::new_array_buffer_from(Vec<u8>)` and `Cx::new_uint8_array_from(Vec<u8>)` move bytes in without copying.
  - `Cx::dispose_realm` and `Cx::run_script_nested` are for the runtime (w2d).

Measured (from `engine/`; the bench loops are the best of 5 × 5 runs, alternating with the before build on a loaded machine):

| | before | after |
| --- | ---: | ---: |
| heap after the `retained` test's last collection (43 KB live) | 12,550 KB | **87 KB** |
| `prop_get` / `method_call` / `construct` | 44.4 / 86.6 / 278.9 ns | **35.9 / 69.2 / 138.8** |
| `int_loop` / `float_loop` / `call_loop` / `fib` / `closures` | 16.7 / 20.9 / 41.0 / 32.2 / 189.2 | 17.2 / 21.0 / 41.5 / 32.8 / 193.8 (within noise: two copies of the before build differ by as much) |
| building a 300k-object tree: longest pause | 14.17 ms (every collection whole) | **4.45 ms** (8 collections, 23 more slices) |
| churn of 3M short-lived objects: total pause, longest | 383 ms, 3.75 ms | 386 ms, 2.65 ms |
| the window, idle private bytes, bbc-news / wikipedia-article / wikipedia-table (median of 3; before is the 03:33 viewer build in `target/membase-w3b`) | 27.8 / 14.5 / 20.6 MB | 28.0 / 14.7 / 20.9 MB |

The windowed pages do not change. An idle page makes no large free, and these pages' JS heaps are small, so the record tables stay flat. Paging pays off where a lot dies at once: the `retained` test, a disposed realm, a page that drops a large structure.

The longest pause left is the final sweep of a large heap (3.4 ms for 300k objects). A host-forced `Cx::collect` is still one whole pause (16 to 21 ms for 900k objects).

test262: **51,066 / 53,801**, 0 regressions against `interp.baseline-j6.status.txt`, 0 crashes. `built-ins/Temporal/Now/instant/return-value-value.js` had started to fail on the clock: `ms * 1e6` as a double put the instant up to 128 ns before `Date.now()`. It is now computed in integers. Under `--engine interp-istress`, `built-ins/{Array,Map,Set,WeakMap,WeakSet,Object,Proxy,Reflect,JSON,Promise,Function}` and `language/{statements/class,expressions/object,statements/generators,expressions/async-function,statements/for-of,eval-code}` give exactly the normal results: 16,365 / 16,494, 0 crashes. Under `interp-stress`, `built-ins/{Array,Object/setPrototypeOf,Object/defineProperty,eval,ArrayBuffer}` and `language/statements/class/elements` also match: 6,040 / 6,069. `tests/interp.rs` runs every program and churn case again under `set_gc_stress_incremental`. It also tests:
  - nine invalidation programs for the inline caches;
  - five for the dense array shortcuts;
  - the compile-strings hook;
  - the byte hooks.

Commands:

```text
bash target/cargo-locked.sh build -p feather-js --release --example bench --example test262 --example js --target-dir target/js -j 2
./target/js/release/examples/bench.exe int_loop float_loop call_loop fib prop_get method_call construct closures
./target/js/release/examples/bench.exe gc retained
bash target/cargo-locked.sh run -p feather-js --release --example test262 --target-dir target/js -j 2 -- --engine interp --threads 2 --compare target/js/test262/interp.baseline-j6.status.txt
bash target/cargo-locked.sh run -p feather-js --release --example test262 --target-dir target/js -j 2 -- --engine interp-istress --threads 2 <directories>
```

Not done:
- Moving records: pages give memory back, but one live record pins its page.
- Caches for calls themselves: the callee's code and frame setup.
- Element (`GetIndex`) caches.
- Concurrent or incremental sweeping.

## 23. J7 as built: non-ISO Temporal calendars and Intl gaps

Built on 2026-12-07 (`J7`). Extends `Temporal` from ISO 8601 to all 16 canonical ECMA-402 / CLDR calendars and closes the remaining `Intl.DateTimeFormat` and `Intl.PluralRules` gaps while keeping `feather-js` `#![forbid(unsafe_code)]` and all ICU FFI in `feather-icu`.

- **Non-ISO calendars in `Temporal`** (`builtins/temporal/calendar.rs`, wired across `mod.rs`, `round.rs`, `date.rs`, `datetime.rs`, `year_month.rs`, `month_day.rs`, `zoned.rs`, `duration.rs`, `now.rs`, `instant.rs`). Every `PlainDate`, `PlainYearMonth`, `PlainMonthDay`, and `ZonedDateTime` stores its `Calendar` in internal slot 4 (`PlainDateTime` in slot 10). Supports all 16 canonical calendars (`iso8601`, `buddhist`, `chinese`, `coptic`, `dangi`, `ethioaa`, `ethiopic`, `gregory`, `hebrew`, `indian`, `islamic-civil`, `islamic-tbla`, `islamic-umalqura`, `japanese`, `persian`, `roc`) plus aliases (`islamicc` -> `islamic-civil`, `ethiopic-amete-alem` -> `ethioaa`) and rejects removed observational identifiers (`islamic`, `islamic-rgsa`).
  - **Pure-Rust O(1) math for 13 calendars**: proleptic Gregorian (`iso8601`, `gregory`, `buddhist`, `roc`, `japanese` with exact `bce`/`ce`/`meiji`/`taisho`/`showa`/`heisei`/`reiwa` era transitions), `coptic`, `ethiopic`, `ethioaa` (13 months `M01`–`M13`), `indian` (Saka), `islamic-civil` / `islamic-tbla` (tabular 30-year cycles), `persian` (exact 33-year Birashk/CLDR cycle), and `hebrew` (Gauss/molad arithmetic in pure Rust, avoiding ICU 72's ICU-22579 Hebrew bug).
  - **Cached ICU tables for 3 calendars** (`crates/icu/native/intl_ext.cpp`, `crates/icu/src/intl.rs`): `feather_icu_cal_year_info` queries `ucal_setMillis`/`ucal_get` in Windows `icu.dll` once per process and caches monotonic tables for `islamic-umalqura` (`1299..=1601`, stitched smoothly to `islamic-civil` outside) and `chinese`/`dangi` (`1600..=2401`, stitched to a monotonic Metonic approximation outside). For `chinese`, guarded patches detect and correct ICU 72's ICU-22460 (`1987` `M06L` vs `M07L` DST bug) and ICU-22382 (`2027-02-06` and `2030-02-03` CNY shifts) without altering newer ICU versions.
  - **Full ECMA-402 calendar operations**: `era`/`eraYear` (with canonical alias resolution and cross-check against `year`), `month`/`monthCode` (including leap months `M01L`–`M12L` and `M13`), alphabetical `PrepareCalendarFields` with `TypeError`-before-`RangeError` ordering in `CalendarResolveFields`, `CalendarMergeFields`, ECMA-402 Table 6 `PlainMonthDay` reference ISO dates (`<= 1972`), `CalendarDateAdd` / `CalendarDateUntil`, calendar-mismatch checks in `until`/`since`, calendar-aware `equals`/`with`/`withCalendar`, `undefined` `weekOfYear`/`yearOfWeek` for non-ISO calendars, and `[u-ca=<cal>]` parsing/serialization (including non-ISO `PlainYearMonth` reference day and `PlainMonthDay` reference year).
- **`Intl.DateTimeFormat` Temporal & proleptic range fixes** (`builtins/intl/date_time_format.rs`, `crates/icu/native/intl_ext.cpp`):
  - Enforces ECMA-402 calendar matching between formatter and Temporal value (including both endpoints in `formatRange`/`formatRangeToParts`, with `iso8601` compatibility rules).
  - Sets `make_proleptic` Gregorian change date to `-INFINITY` (instead of `-8.64e15`) so `-271821-04-19` stays proleptic Gregorian, and implements proleptic Gregorian range formatting (`join_proleptic_range`) for dates before 1582-10-15 and Temporal dates outside `Date`'s `±8.64e15 ms` range.
  - Preserves explicit `timeZoneName` (e.g., `"long"`) in `ZonedDateTime.prototype.toLocaleString` instead of overwriting it with `"short"`.
- **`Intl.PluralRules.prototype.selectRange(start, end)`** (`builtins/intl/plural_rules.rs`, `crates/icu/native/intl_ext.cpp`, `crates/icu/src/intl.rs`): reads CLDR's `pluralRanges` resource bundle from `icu.dll` (`resource_pairs`, cached per process) and compares ICU's formatted start/end strings (`feather_icu_plural2_select_formatted` via `unumf_resultAsValue`) for the equal-formatted fast path.
- **`Intl.Locale.prototype.getWeekInfo()`**: `feather-icu::intl::week_info` reads `UCAL_MINIMAL_DAYS_IN_FIRST_WEEK`, and `locale.rs` intentionally returns `{ firstDay, weekend }` only (TC39 removed `minimalDays` prior to Stage 4, asserted by `intl402/Locale/prototype/getWeekInfo/output-object-keys.js`).

Measured (`test262`, `score.py`, `conformance`, `bench`):

- **test262**: **52,860 / 53,801 (98.25%)**, up from 51,066 (**+1,794 newly passing, 0 newly failing** against `interp.j7base.txt`, **0 crashes**, **0 skipped**; runs 101,665 / 103,360 = 98.36%).
  - Stage 1: **16,067 / 16,067 (100.00%)**, Stage 2: **11,622 / 11,622 (100.00%)**, Stage 3: **8,192 / 8,192 (100.00%)**, Stage 4: **3,254 / 3,260 (99.82%)**, Stage 5: **3,856 / 3,968 (97.18%)**, Stage 6: **1,549 / 1,591 (97.36%)**, Stage 7: **4,629 / 4,629 (100.00%)**, Stage 8: **1,641 / 1,663 (98.68%, +300)**, Stage 9: **2,050 / 2,809 (72.98%, +1,494)**.
  - **`intl402`**: **3,369 / 3,394 (99.26%, +1,794)**: `intl402/Temporal` **2,035 / 2,040 (99.75%, +1,774)**, `intl402/DateTimeFormat` **239 / 246 (97.15%, +20)**, `intl402/PluralRules` **53 / 53 (100.00%)**, `intl402/Locale` **187 / 190 (98.42%)**.
- **GC stress**: `test262.exe --engine interp-stress --threads 2 intl402/Temporal intl402/PluralRules intl402/Locale` scores **2,274 / 2,283 (99.61%)**, **0 crashes**, **0 rooting errors** (matches normal mode on every test except the pre-existing quadratic `ZonedDateTime/prototype/equals/canonical-not-equal.js` hitting budget under stress).
- **Remaining 25 `intl402` failures (all Windows ICU 72 / CLDR 42 / tzdata 2022g data age)**:
  - 6x `RelativeTimeFormat` Polish grouping (`1 000` vs `1000`);
  - 6x missing TZDB entries `Asia/Urumqi`, `Asia/Kashgar`, `Asia/Choibalsan` (5 in `intl402/Temporal/ZonedDateTime`, 1 in `intl402/DateTimeFormat`);
  - 4x `DateTimeFormat` `temporal-objects-resolved-time-zone.js` (ICU 72 U+202F vs ASCII space between skeleton and style patterns);
  - 3x `Locale` (`und-150`, `hy-arevmda` likely subtags);
  - 2x `Intl` (`LSM` currency name, `gara` numbering system) + 2x `NumberFormat` (`gara`, `en-IN` compact `1T` vs `1K`);
  - 1x `DateTimeFormat/prototype/formatToParts/era.js` (ICU 72 `islamic-civil` era);
  - 1x `DateTimeFormat/prototype/formatToParts/compare-to-temporal-lunisolar.js` (ICU 72 `udat` Hebrew 2046-10-30 bug ICU-22579: pure-Rust Temporal Hebrew matches CLDR/spec and passes `hebrew-keviah.js`, while ICU 72's `udat` formats day 29 instead of 30).
- **Unit & integration tests / lint / conformance / bench**: `cargo clippy -p feather-icu -p feather-js --all-targets -- -D warnings` (0 warnings, 0 MSVC `/W4` warnings); `cargo test -p feather-icu -p feather-js` all pass (`icu_suite` 15/15, `feather-js` lib 88/88, `interp` 36/36, `interp_robustness` 5/5, `robustness` 9/9, `syntax` 17/17, `test262` 15/15); `conformance.exe` unchanged (1,983/1,983 pass, 0 unexpected); `bench.exe` unchanged (`retained` 87 KB after collection, incremental GC longest pause 3.70 ms).
