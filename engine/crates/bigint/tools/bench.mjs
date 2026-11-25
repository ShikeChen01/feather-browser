#!/usr/bin/env node
/**
 * Benchmarks `feather-bigint` (release build) alongside Node.js (V8) on the
 * exact same operands on the same machine:
 *   - multiply two 10,000-bit numbers
 *   - divide 20,000-bit / 10,000-bit and 10,000-bit / 5,000-bit
 *   - toString(10) of a 100,000-bit number
 *
 * Usage (from engine/):
 *   node crates/bigint/tools/bench.mjs
 */

import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const ENGINE_DIR = path.resolve(__dirname, "..", "..", "..");

console.log(`=== Node.js ${process.version} (V8 ${process.versions.v8}) ===`);

const a10k = (1n << 10000n) / 3n;
const b10k = (1n << 10000n) / 7n;
const a20k = a10k * b10k + 123456789n;
const b5k = b10k >> 5000n;
const x100k = (1n << 100000n) / 3n;

function bench(name, iters, fn) {
  let sink;
  for (let i = 0; i < 5; i++) sink = fn();
  const t0 = process.hrtime.bigint();
  for (let i = 0; i < iters; i++) sink = fn();
  const ns = Number(process.hrtime.bigint() - t0);
  const usPerOp = ns / 1e3 / iters;
  const totalMs = ns / 1e6;
  console.log(`${name.padEnd(30)} ${usPerOp.toFixed(2).padStart(10)} us/op  (${iters} iters, ${totalMs.toFixed(1)} ms total)`);
  return sink;
}

bench("mul 10,000-bit x 10,000-bit", 2000, () => a10k * b10k);
bench("div 20,000-bit / 10,000-bit", 2000, () => a20k / b10k);
bench("div 10,000-bit / 5,000-bit", 2000, () => a10k / b5k);
bench("to_string(10) 100,000-bit", 50, () => x100k.toString(10));

console.log("\n=== feather-bigint (release) ===");
const res = spawnSync(
  "cargo",
  ["run", "--release", "-p", "feather-bigint", "--target-dir", "target/bigint", "-j", "4", "--example", "bench"],
  { cwd: ENGINE_DIR, stdio: "inherit" }
);
process.exit(res.status ?? 1);
