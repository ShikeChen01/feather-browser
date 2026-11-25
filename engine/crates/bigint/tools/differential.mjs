#!/usr/bin/env node
/**
 * Differential test corpus generator & runner comparing V8 (Node.js) against
 * `feather-bigint`. Generates 50,000+ cases across every BigInt operation,
 * special values, large operands (up to 4,096+ bits), and every error path.
 *
 * Usage (from engine/):
 *   node crates/bigint/tools/differential.mjs           # build + run + report
 *   node crates/bigint/tools/differential.mjs --emit    # print TSV corpus to stdout
 *   node crates/bigint/tools/differential.mjs --no-build
 */

import path from "node:path";
import { spawnSync, spawn } from "node:child_process";
import { fileURLToPath } from "node:url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const CRATE_DIR = path.resolve(__dirname, "..");
const ENGINE_DIR = path.resolve(CRATE_DIR, "..", "..");

const args = new Set(process.argv.slice(2));
const emitOnly = args.has("--emit");
const noBuild = args.has("--no-build");

// Deterministic PRNG (xoshiro128** / splitmix64-like) for reproducible corpus.
let seed = 0x2026_1125_B161_7701n;
function nextU64() {
  seed = (seed + 0x9e3779b97f4a7c15n) & 0xffffffffffffffffn;
  let z = seed;
  z = ((z ^ (z >> 30n)) * 0xbf58476d1ce4e5b9n) & 0xffffffffffffffffn;
  z = ((z ^ (z >> 27n)) * 0x94d049bb133111ebn) & 0xffffffffffffffffn;
  return z ^ (z >> 31n);
}
function nextU32() {
  return Number(nextU64() & 0xffffffffn);
}
function randInt(lo, hi) {
  return lo + (nextU32() % (hi - lo + 1));
}
function pick(arr) {
  return arr[nextU32() % arr.length];
}

function randBigIntBits(bits, allowNeg = true) {
  if (bits === 0) return 0n;
  let v = 0n;
  let rem = bits;
  while (rem >= 64) {
    v = (v << 64n) | nextU64();
    rem -= 64;
  }
  if (rem > 0) {
    const mask = (1n << BigInt(rem)) - 1n;
    v = (v << BigInt(rem)) | (nextU64() & mask);
  }
  if (allowNeg && (nextU32() & 1) === 1) {
    v = -v;
  }
  return v;
}

function encodeHexU16(str) {
  let out = "";
  for (let i = 0; i < str.length; i++) {
    out += str.charCodeAt(i).toString(16).toUpperCase().padStart(4, "0");
  }
  return out;
}

const f64Buf = new ArrayBuffer(8);
const f64View = new Float64Array(f64Buf);
const u64View = new BigUint64Array(f64Buf);
function f64ToHexBits(x) {
  if (Number.isNaN(x)) return "7ff8000000000000";
  f64View[0] = x;
  return u64View[0].toString(16).padStart(16, "0");
}
function f64ResultTag(x) {
  if (Number.isNaN(x)) return "OK:NAN";
  f64View[0] = x;
  return "OK:" + u64View[0].toString(16).padStart(16, "0");
}

function biHex(v) {
  return v.toString(16);
}

function evalBiRes(fn) {
  try {
    return "OK:" + biHex(fn());
  } catch (e) {
    return "ERR:" + e.name;
  }
}

// Curated edge-case BigInt pool covering limb boundaries, powers of 2, signs, etc.
const SPECIAL_BIGINT = [
  0n, 1n, -1n, 2n, -2n, 3n, -3n, 7n, -7n, 10n, -10n, 16n, -16n,
  127n, -127n, 128n, -128n, 255n, -255n, 256n, -256n,
  0x7fffffffn, -0x80000000n, 0xffffffffn, -0xffffffffn,
  (1n << 53n) - 1n, 1n << 53n, (1n << 53n) + 1n, -((1n << 53n) + 1n),
  (1n << 63n) - 1n, 1n << 63n, -(1n << 63n), (1n << 63n) + 1n,
  (1n << 64n) - 1n, 1n << 64n, -(1n << 64n), (1n << 64n) + 1n, -((1n << 64n) - 1n),
  (1n << 65n) - 1n, -(1n << 65n),
  (1n << 127n) - 1n, -(1n << 127n),
  (1n << 128n) - 1n, 1n << 128n, -(1n << 128n), -((1n << 128n) + 1n),
  (1n << 192n) - 1n, -(1n << 192n),
  (1n << 256n) - 1n, -(1n << 256n),
  (1n << 512n) - 1n, -(1n << 512n),
  (1n << 1024n) - (1n << 971n), // f64::MAX
  (1n << 1024n) - (1n << 970n) - 1n,
  (1n << 1024n) - (1n << 970n), // exact overflow boundary to Infinity
  -((1n << 1024n) - (1n << 970n)),
  (1n << 2048n) - 1n, -(1n << 2048n),
  (1n << 2100n) / 3n, -((1n << 2100n) / 7n),
  (1n << 3500n) / 13n, -((1n << 3500n) / 17n),
];

const SPECIAL_F64 = [
  0.0, -0.0, 1.0, -1.0, 2.0, -2.0, 0.5, -0.5, 1.5, -1.5, 0.1, -0.1,
  Number.MIN_VALUE, -Number.MIN_VALUE,
  2.2250738585072014e-308, -2.2250738585072014e-308,
  Number.EPSILON, 1 + Number.EPSILON,
  42.0, -42.0, 2147483647.0, -2147483648.0, 4294967295.0, 4294967296.0,
  Number.MAX_SAFE_INTEGER, -Number.MAX_SAFE_INTEGER,
  9007199254740992.0, -9007199254740992.0,
  9007199254740994.0, -9007199254740994.0,
  2 ** 63, -(2 ** 63), 2 ** 64, -(2 ** 64),
  2 ** 100, -(2 ** 100), 2 ** 500, -(2 ** 500),
  Number.MAX_VALUE, -Number.MAX_VALUE,
  Infinity, -Infinity, NaN,
];

function generateAll(emit) {
  function row(group, op, a1, a2, expected) {
    emit(`CASE\t${group}\t${op}\t${a1}\t${a2}\t${expected}`);
  }

  // =========================================================================
  // 1. Binary arithmetic: add, sub, mul, div, rem (~25,000 cases)
  // =========================================================================
  // 1a. Exhaustive pairs on core specials (first 24 elements = 576 pairs x 5 ops = 2,880)
  const core = SPECIAL_BIGINT.slice(0, 24);
  for (const a of core) {
    const ah = biHex(a);
    for (const b of core) {
      const bh = biHex(b);
      row("arith_special", "add", ah, bh, evalBiRes(() => a + b));
      row("arith_special", "sub", ah, bh, evalBiRes(() => a - b));
      row("arith_special", "mul", ah, bh, evalBiRes(() => a * b));
      row("arith_special", "div", ah, bh, evalBiRes(() => a / b));
      row("arith_special", "rem", ah, bh, evalBiRes(() => a % b));
    }
  }

  // 1b. Random across bit widths from tiny (0..16) through multi-limb, Karatsuba (>2048), up to 4500 bits
  const bitBuckets = [
    [0, 8], [8, 32], [32, 65], [63, 130], [128, 300],
    [300, 1024], [1024, 2200], [2048, 3600], [3200, 4500],
  ];
  // 4,400 pairs x 5 ops = 22,000 cases
  for (let i = 0; i < 4400; i++) {
    const b1 = pick(bitBuckets);
    const b2 = pick(bitBuckets);
    // Mix balanced and unbalanced sizes
    const a = randBigIntBits(randInt(b1[0], b1[1]));
    const b = i % 97 === 0 ? 0n : randBigIntBits(randInt(b2[0], b2[1]));
    const ah = biHex(a);
    const bh = biHex(b);
    row("arith_rand", "add", ah, bh, evalBiRes(() => a + b));
    row("arith_rand", "sub", ah, bh, evalBiRes(() => a - b));
    row("arith_rand", "mul", ah, bh, evalBiRes(() => a * b));
    row("arith_rand", "div", ah, bh, evalBiRes(() => a / b));
    row("arith_rand", "rem", ah, bh, evalBiRes(() => a % b));
  }

  // 1c. Adversarial division (exact multiples, quotient near 2^64-1, Knuth D6 add-back patterns)
  for (let i = 0; i < 500; i++) {
    const qBits = randInt(64, 512);
    const dBits = randInt(65, 512);
    const q = randBigIntBits(qBits);
    let d = randBigIntBits(dBits, true);
    if (d === 0n) d = 1n;
    const rem = randBigIntBits(Math.min(dBits - 1, 128), false);
    const sign = (nextU32() & 1) ? 1n : -1n;
    const a = q * d + sign * (rem % (d < 0n ? -d : d));
    row("div_adversarial", "div", biHex(a), biHex(d), evalBiRes(() => a / d));
    row("div_adversarial", "rem", biHex(a), biHex(d), evalBiRes(() => a % d));
  }

  // =========================================================================
  // 2. Exponentiation (~2,000 cases)
  // =========================================================================
  const powBases = [-100n, -16n, -10n, -3n, -2n, -1n, 0n, 1n, 2n, 3n, 5n, 10n, 16n, 255n, (1n << 64n) - 1n, -(1n << 64n)];
  const powExps = [-100n, -2n, -1n, 0n, 1n, 2n, 3n, 4n, 7n, 13n, 32n, 63n, 64n, 65n, 100n];
  for (const a of powBases) {
    for (const e of powExps) {
      row("pow", "pow", biHex(a), biHex(e), evalBiRes(() => a ** e));
    }
  }
  // Huge exponents on 0, 1, -1 and overflow error paths
  const hugeExps = [1n << 40n, 1n << 100n, (1n << 100n) + 1n, -(1n << 100n)];
  for (const a of [-2n, -1n, 0n, 1n, 2n, 3n]) {
    for (const e of hugeExps) {
      row("pow_limits", "pow", biHex(a), biHex(e), evalBiRes(() => a ** e));
    }
  }
  for (let i = 0; i < 1600; i++) {
    const bits = randInt(1, 64);
    const a = randBigIntBits(bits);
    const maxE = bits <= 4 ? 400 : bits <= 16 ? 100 : 40;
    const e = i % 15 === 0 ? -BigInt(randInt(1, 50)) : BigInt(randInt(0, maxE));
    row("pow_rand", "pow", biHex(a), biHex(e), evalBiRes(() => a ** e));
  }

  // =========================================================================
  // 3. Bitwise & Unary (~10,000 cases)
  // =========================================================================
  for (const a of SPECIAL_BIGINT) {
    const ah = biHex(a);
    row("unary", "neg", ah, "", "OK:" + biHex(-a));
    row("unary", "bitnot", ah, "", evalBiRes(() => ~a));
  }
  for (let i = 0; i < 500; i++) {
    const a = randBigIntBits(randInt(0, 2200));
    const ah = biHex(a);
    row("unary", "neg", ah, "", "OK:" + biHex(-a));
    row("unary", "bitnot", ah, "", evalBiRes(() => ~a));
  }
  for (let i = 0; i < 3000; i++) {
    const a = i < SPECIAL_BIGINT.length ? SPECIAL_BIGINT[i] : randBigIntBits(randInt(0, 1024));
    const b = i < SPECIAL_BIGINT.length
      ? SPECIAL_BIGINT[(i * 7 + 3) % SPECIAL_BIGINT.length]
      : randBigIntBits(randInt(0, 1024));
    const ah = biHex(a);
    const bh = biHex(b);
    row("bitwise", "bitand", ah, bh, evalBiRes(() => a & b));
    row("bitwise", "bitor", ah, bh, evalBiRes(() => a | b));
    row("bitwise", "bitxor", ah, bh, evalBiRes(() => a ^ b));
  }

  // =========================================================================
  // 4. Shifts << and >> (~5,000 cases)
  // =========================================================================
  const shiftAmounts = [
    -(1n << 100n), -(1n << 30n), -1000n, -256n, -129n, -128n, -127n,
    -65n, -64n, -63n, -17n, -2n, -1n, 0n, 1n, 2n, 17n,
    63n, 64n, 65n, 127n, 128n, 129n, 256n, 1000n,
    1n << 30n, 1n << 100n,
  ];
  for (const a of SPECIAL_BIGINT.slice(0, 30)) {
    for (const s of shiftAmounts) {
      row("shift_special", "shl", biHex(a), biHex(s), evalBiRes(() => a << s));
      row("shift_special", "shr", biHex(a), biHex(s), evalBiRes(() => a >> s));
    }
  }
  for (let i = 0; i < 1800; i++) {
    const a = randBigIntBits(randInt(0, 1024));
    const s = BigInt(randInt(-1200, 1200));
    row("shift_rand", "shl", biHex(a), biHex(s), evalBiRes(() => a << s));
    row("shift_rand", "shr", biHex(a), biHex(s), evalBiRes(() => a >> s));
  }

  // =========================================================================
  // 5. Comparisons: BigInt vs BigInt and BigInt vs f64 (~6,500 cases)
  // =========================================================================
  for (let i = 0; i < 1500; i++) {
    const a = i < 400 ? pick(SPECIAL_BIGINT) : randBigIntBits(randInt(0, 1024));
    const b = i % 5 === 0 ? a : (i < 400 ? pick(SPECIAL_BIGINT) : randBigIntBits(randInt(0, 1024)));
    const ord = a < b ? "<" : a > b ? ">" : "=";
    row("cmp", "cmp", biHex(a), biHex(b), "OK:" + ord);
  }

  // BigInt vs f64: specials x specials + random near f64 powers of 2
  for (const a of SPECIAL_BIGINT.slice(0, 40)) {
    for (const f of SPECIAL_F64) {
      const ord = Number.isNaN(f) ? "NaN" : (a < f ? "<" : a > f ? ">" : "=");
      const eq = a == f; // eslint-disable-line eqeqeq
      row("cmp_f64", "cmp_f64", biHex(a), f64ToHexBits(f), `OK:${ord},eq=${eq}`);
    }
  }
  for (let i = 0; i < 3000; i++) {
    // Generate interesting f64 values and BigInts near them!
    let f;
    const mode = i % 6;
    if (mode === 0) {
      f = pick(SPECIAL_F64);
    } else if (mode === 1) {
      // Exact power-of-2 integer f64 beyond 2^53
      const exp = randInt(53, 1023);
      const mant = Number((nextU64() & ((1n << 52n) - 1n)) | (1n << 52n));
      f = mant * (2 ** (exp - 52)) * ((nextU32() & 1) ? -1 : 1);
    } else if (mode === 2) {
      // Fractional f64 with integer part in 0..2^53
      f = (randInt(-100000, 100000) + (randInt(0, 999) / 1000));
    } else {
      // Arbitrary f64 bit pattern
      u64View[0] = nextU64();
      f = f64View[0];
    }
    let a;
    if (Number.isFinite(f) && (i % 2 === 0)) {
      const base = BigInt(Math.trunc(f));
      const delta = BigInt(randInt(-3, 3));
      a = base + delta;
    } else {
      a = randBigIntBits(randInt(0, 1200));
    }
    const ord = Number.isNaN(f) ? "NaN" : (a < f ? "<" : a > f ? ">" : "=");
    const eq = a == f; // eslint-disable-line eqeqeq
    row("cmp_f64_rand", "cmp_f64", biHex(a), f64ToHexBits(f), `OK:${ord},eq=${eq}`);
  }

  // =========================================================================
  // 6. Conversions: from_f64, to_f64, to_i64, to_u64, as_int_n, as_uint_n (~6,000 cases)
  // =========================================================================
  for (const f of SPECIAL_F64) {
    row("from_f64", "from_f64", f64ToHexBits(f), "", evalBiRes(() => BigInt(f)));
  }
  for (let i = 0; i < 800; i++) {
    let f;
    if (i % 3 === 0) {
      const exp = randInt(0, 1023);
      const mant = Number((nextU64() & ((1n << 52n) - 1n)) | (1n << 52n));
      f = Math.trunc(mant * (2 ** (exp - 52))) * ((nextU32() & 1) ? -1 : 1);
      if (!Number.isFinite(f)) f = Number.MAX_VALUE;
    } else {
      u64View[0] = nextU64();
      f = f64View[0];
    }
    row("from_f64", "from_f64", f64ToHexBits(f), "", evalBiRes(() => BigInt(f)));
  }

  // to_f64: exact ties-to-even at many bit widths (53..1025)
  for (const a of SPECIAL_BIGINT) {
    row("to_f64", "to_f64", biHex(a), "", f64ResultTag(Number(a)));
  }
  for (let shift = 1; shift <= 972; shift += 7) {
    // Construct exact halfway values: ((even_or_odd << shift) | (1 << (shift-1))) + {-1, 0, +1}
    const topEven = (1n << 52n) + (nextU64() & ((1n << 51n) - 1n)) * 2n;
    const topOdd = topEven + 1n;
    const half = 1n << BigInt(shift - 1);
    for (const top of [topEven, topOdd]) {
      const base = (top << BigInt(shift)) | half;
      for (const delta of [-1n, 0n, 1n]) {
        const pos = base + delta;
        row("to_f64_ties", "to_f64", biHex(pos), "", f64ResultTag(Number(pos)));
        row("to_f64_ties", "to_f64", biHex(-pos), "", f64ResultTag(Number(-pos)));
      }
    }
  }
  // Exact 1024-bit overflow boundary neighborhood
  const ovfThresh = (1n << 1024n) - (1n << 970n);
  for (const d of [-2n, -1n, 0n, 1n, 2n, -(1n << 970n), 1n << 970n]) {
    const v = ovfThresh + d;
    row("to_f64_ties", "to_f64", biHex(v), "", f64ResultTag(Number(v)));
    row("to_f64_ties", "to_f64", biHex(-v), "", f64ResultTag(Number(-v)));
  }

  // as_int_n, as_uint_n, to_i64, to_u64
  const i64Arr = new BigInt64Array(1);
  const u64Arr = new BigUint64Array(1);
  const bitWidths = [0, 1, 2, 7, 8, 16, 31, 32, 63, 64, 65, 127, 128, 129, 256, 512, 2 ** 53 - 1];
  for (const a of SPECIAL_BIGINT.slice(0, 35)) {
    const ah = biHex(a);
    i64Arr[0] = a;
    u64Arr[0] = a;
    row("wrap64", "to_i64", ah, "", "OK:" + i64Arr[0].toString());
    row("wrap64", "to_u64", ah, "", "OK:" + u64Arr[0].toString());
    for (const w of bitWidths) {
      row("as_n", "as_int_n", ah, String(w), evalBiRes(() => BigInt.asIntN(w, a)));
      row("as_n", "as_uint_n", ah, String(w), evalBiRes(() => BigInt.asUintN(w, a)));
    }
  }
  for (let i = 0; i < 1000; i++) {
    const a = randBigIntBits(randInt(0, 400));
    const ah = biHex(a);
    i64Arr[0] = a;
    u64Arr[0] = a;
    row("wrap64", "to_i64", ah, "", "OK:" + i64Arr[0].toString());
    row("wrap64", "to_u64", ah, "", "OK:" + u64Arr[0].toString());
    const w = randInt(0, 450);
    row("as_n", "as_int_n", ah, String(w), evalBiRes(() => BigInt.asIntN(w, a)));
    row("as_n", "as_uint_n", ah, String(w), evalBiRes(() => BigInt.asUintN(w, a)));
  }

  // =========================================================================
  // 7. StringToBigInt, from_radix_digits, and to_string(radix) (~4,500 cases)
  // =========================================================================
  const wsChars = [
    "\t", "\n", "\v", "\f", "\r", " ", "\u00A0", "\u1680",
    "\u2000", "\u2001", "\u2002", "\u2003", "\u2004", "\u2005",
    "\u2006", "\u2007", "\u2008", "\u2009", "\u200A",
    "\u2028", "\u2029", "\u202F", "\u205F", "\u3000", "\uFEFF",
  ];
  const strCases = [
    "", " ", "   \t\r\n  ", "0", "+0", "-0", "00000", "+000123", "-000123",
    "010", "0x0", "0X0", "0xdeadBEEF", "0X123456789abcdef0123456789abcdef",
    "0o0", "0O777777777777777777777777", "0b0", "0B1010101010101010101010101010101010101010",
    "+", "-", "+0x1", "-0x1", "+0X1", "-0o7", "+0o7", "+0b1", "-0b1",
    "0x", "0X", "0o", "0O", "0b", "0B",
    "1_000", "0x1_0", "1.0", "1e2", "1n", "-1n", "1 2", " 1 2 ",
    "0x1g", "0o8", "0b2", "abc", "NaN", "Infinity", "-Infinity", "+Infinity",
    "\u180E1", "1\u180E", "\u200B1", "\u00001", "1\u0000",
    "\uD8001", "1\uDFFF",
    "9".repeat(1000), "-" + "9".repeat(1000), "0x" + "f".repeat(1000),
    "0b" + "1".repeat(3000), "0o" + "7".repeat(1000),
  ];
  for (const ws of wsChars) {
    strCases.push(ws);
    strCases.push(ws + "123" + ws);
    strCases.push(ws + "-0" + ws);
    strCases.push(ws + "0x1f" + ws);
    strCases.push(ws + "0b101" + ws);
    strCases.push(ws + "0o77" + ws);
  }
  for (const s of strCases) {
    row("parse_str", "parse_str", encodeHexU16(s), "", evalBiRes(() => BigInt(s)));
  }
  for (let i = 0; i < 600; i++) {
    const v = randBigIntBits(randInt(0, 3500));
    const form = i % 5;
    let s;
    if (form === 0) s = v.toString(10);
    else if (form === 1) s = (v >= 0n ? "+" : "") + v.toString(10);
    else if (form === 2) s = v >= 0n ? "0x" + v.toString(16) : "-" + (-v).toString(10);
    else if (form === 3) s = v >= 0n ? "0o" + v.toString(8) : "  " + v.toString(10) + "\t";
    else s = v >= 0n ? "0b" + v.toString(2) : v.toString(10);
    row("parse_str", "parse_str", encodeHexU16(s), "", evalBiRes(() => BigInt(s)));
  }

  // from_radix_digits (for all radices 2..=36 + invalid radices/strings)
  for (let r = 2; r <= 36; r++) {
    for (let k = 0; k < 25; k++) {
      const v = randBigIntBits(randInt(0, 2600), false);
      const s = v.toString(r);
      const upper = (k % 2 === 0) ? s : s.toUpperCase();
      row("from_radix", "from_radix", upper, String(r), "OK:" + biHex(v));
    }
  }
  for (const badR of [-1, 0, 1, 37, 100]) {
    row("from_radix", "from_radix", "10", String(badR), "ERR:RangeError");
  }
  for (const [s, r] of [["", 10], ["-1", 10], ["+1", 10], [" 1", 10], ["2", 2], ["8", 8], ["g", 16]]) {
    row("from_radix", "from_radix", s, String(r), "ERR:SyntaxError");
  }

  // to_string(radix 2..=36) from tiny to 4,500+ bits + invalid radices
  for (let r = 2; r <= 36; r++) {
    for (const a of [0n, 1n, -1n, BigInt(r - 1), BigInt(r), -BigInt(r), (1n << 64n) - 1n, -(1n << 128n)]) {
      row("to_str", "to_str", biHex(a), String(r), "OK:" + a.toString(r));
    }
  }
  for (const badR of [-1, 0, 1, 37, 255]) {
    row("to_str", "to_str", "10", String(badR), "ERR:RangeError");
  }
  for (let i = 0; i < 2200; i++) {
    const r = (i % 35) + 2;
    const bits = i < 600 ? randInt(0, 128) : i < 1400 ? randInt(128, 2200) : randInt(2200, 4500);
    const v = randBigIntBits(bits);
    row("to_str", "to_str", biHex(v), String(r), "OK:" + v.toString(r));
  }
}

if (emitOnly) {
  let buf = [];
  generateAll((line) => {
    buf.push(line);
    if (buf.length >= 2048) {
      process.stdout.write(buf.join("\n") + "\n");
      buf = [];
    }
  });
  if (buf.length > 0) {
    process.stdout.write(buf.join("\n") + "\n");
  }
  process.exit(0);
}

// Build Rust differential runner (unless --no-build)
if (!noBuild) {
  const build = spawnSync(
    "cargo",
    ["build", "--release", "-p", "feather-bigint", "--target-dir", "target/bigint", "-j", "4", "--example", "differential"],
    { cwd: ENGINE_DIR, stdio: "inherit" }
  );
  if (build.status !== 0) {
    process.exit(build.status ?? 1);
  }
}

const exeName = process.platform === "win32" ? "differential.exe" : "differential";
const binPath = path.join(ENGINE_DIR, "target", "bigint", "release", "examples", exeName);

const child = spawn(binPath, [], { cwd: ENGINE_DIR, stdio: ["pipe", "inherit", "inherit"] });

let buf = [];
let count = 0;
function flush() {
  if (buf.length === 0) return;
  const chunk = buf.join("\n") + "\n";
  buf = [];
  child.stdin.write(chunk);
}

generateAll((line) => {
  count++;
  buf.push(line);
  if (buf.length >= 2048) flush();
});
flush();
child.stdin.end();

child.on("close", (code) => {
  process.exit(code ?? 1);
});
