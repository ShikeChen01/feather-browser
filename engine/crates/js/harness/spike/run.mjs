// The programs of the execution-model experiment (examples/exec_spike.rs) on
// the engine inside Node, for scale:
//
//   node --jitless crates/js/harness/spike/run.mjs    # V8's bytecode interpreter alone
//   node crates/js/harness/spike/run.mjs              # with its compilers
//
// Prints nanoseconds per iteration, best of seven runs.

import { readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
for (const name of ['int_loop', 'float_loop', 'call_loop', 'fib']) {
  const source = readFileSync(path.join(here, `${name}.js`), 'utf8');
  const iterations = Number(/^\/\/ iterations: (\d+)/.exec(source)[1]);
  let best = Infinity;
  let result;
  for (let run = 0; run < 7; run++) {
    // The program's functions become locals of a fresh function each time,
    // so every run starts cold and no lookup goes through the global object.
    const program = new Function(`${source}\nreturn main();`);
    const started = process.hrtime.bigint();
    result = program();
    best = Math.min(best, Number(process.hrtime.bigint() - started));
  }
  console.log(`${name.padEnd(11)} ${(best / iterations).toFixed(2).padStart(8)} ns   result ${result}`);
}
