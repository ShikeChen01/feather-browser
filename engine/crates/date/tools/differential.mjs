#!/usr/bin/env node
/**
 * Differential test corpus generator & runner comparing V8 (Node.js) against
 * `feather-date` across four fixed time zones (`UTC`, `America/New_York`,
 * `Asia/Kolkata`, `Australia/Lord_Howe`), generating 30,000+ cases plus
 * harvested test262 Date cases.
 *
 * Usage (from engine/):
 *   node crates/date/tools/differential.mjs           # build + run all 4 zones + report
 *   node crates/date/tools/differential.mjs --emit    # print TSV corpus for all 4 zones
 *   node crates/date/tools/differential.mjs --no-build
 */

import fs from "node:fs";
import path from "node:path";
import { spawnSync, spawn } from "node:child_process";
import { fileURLToPath } from "node:url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const CRATE_DIR = path.resolve(__dirname, "..");
const ENGINE_DIR = path.resolve(CRATE_DIR, "..", "..");
const TEST262_DATE_DIR = path.join(ENGINE_DIR, "conformance", "test262", "test", "built-ins", "Date");
const TEST262_ANNEXB_DIR = path.join(ENGINE_DIR, "conformance", "test262", "test", "annexB", "built-ins", "Date");

const ZONES = ["UTC", "America/New_York", "Asia/Kolkata", "Australia/Lord_Howe"];

// Worker mode: generate TSV for a single TZ (called by orchestrator with TZ=<zone>)
const zoneFlagIdx = process.argv.indexOf("--zone");
if (zoneFlagIdx !== -1) {
  const zoneId = process.argv[zoneFlagIdx + 1];
  runSingleZoneWorker(zoneId);
  process.exit(0);
}

// ============================================================================
// Orchestrator mode
// ============================================================================
const args = new Set(process.argv.slice(2));
const emitOnly = args.has("--emit");
const noBuild = args.has("--no-build");

if (emitOnly) {
  for (const z of ZONES) {
    const r = spawnSync(process.execPath, [__filename, "--zone", z], {
      cwd: ENGINE_DIR,
      env: { ...process.env, TZ: z },
      stdio: ["ignore", "inherit", "inherit"],
    });
    if (r.status !== 0) process.exit(r.status ?? 1);
  }
  process.exit(0);
}

if (!noBuild) {
  const build = spawnSync(
    "cargo",
    ["build", "--release", "-p", "feather-date", "--target-dir", "target/date", "-j", "4", "--example", "differential"],
    { cwd: ENGINE_DIR, stdio: "inherit" }
  );
  if (build.status !== 0) process.exit(build.status ?? 1);
}

const exeName = process.platform === "win32" ? "differential.exe" : "differential";
const binPath = path.join(ENGINE_DIR, "target", "date", "release", "examples", exeName);

const rustChild = spawn(binPath, [], { cwd: ENGINE_DIR, stdio: ["pipe", "inherit", "inherit"] });

async function feedAllZones() {
  for (const z of ZONES) {
    await new Promise((resolve, reject) => {
      const worker = spawn(process.execPath, [__filename, "--zone", z], {
        cwd: ENGINE_DIR,
        env: { ...process.env, TZ: z },
        stdio: ["ignore", "pipe", "inherit"],
      });
      worker.stdout.on("data", (chunk) => {
        if (!rustChild.stdin.write(chunk)) {
          worker.stdout.pause();
          rustChild.stdin.once("drain", () => worker.stdout.resume());
        }
      });
      worker.on("error", reject);
      worker.on("close", (code) => {
        if (code !== 0) reject(new Error(`worker for ${z} exited with ${code}`));
        else resolve();
      });
    });
  }
  rustChild.stdin.end();
}

feedAllZones().catch((err) => {
  console.error(err);
  process.exit(1);
});

rustChild.on("close", (code) => {
  process.exit(code ?? 1);
});

// ============================================================================
// Single-zone worker
// ============================================================================

function encodeHexUtf8(str) {
  return Buffer.from(str, "utf8").toString("hex");
}

function fmtNum(v) {
  if (Number.isNaN(v)) return "NaN";
  if (v === Infinity) return "Inf";
  if (v === -Infinity) return "-Inf";
  if (Object.is(v, -0)) return "-0";
  return String(v);
}

function fmtArg(v) {
  return v === undefined ? "_" : fmtNum(v);
}

function dayFromYear(y) {
  return (
    365 * (y - 1970) +
    Math.floor((y - 1969) / 4) -
    Math.floor((y - 1901) / 100) +
    Math.floor((y - 1601) / 400)
  );
}
function isLeapYear(y) {
  return y % 4 === 0 && (y % 100 !== 0 || y % 400 === 0);
}
function monthOffset(m) {
  return [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334][m];
}

/**
 * Exact millisecond offset (local - utc) and bracketed display name at UTC ms `t`
 * as computed by Node/V8 in the current process TZ. Computes local ms without
 * TimeClip so ±8.64e15 endpoints never clip to NaN.
 */
function exactZoneInfo(t) {
  const clamped = Math.max(-8.64e15, Math.min(8.64e15, Math.trunc(t)));
  const d = new Date(clamped);
  const y = d.getFullYear();
  const m = d.getMonth();
  const dt = d.getDate();
  const localDay =
    dayFromYear(y) + monthOffset(m) + (isLeapYear(y) && m >= 2 ? 1 : 0) + (dt - 1);
  const localMs =
    localDay * 86_400_000 +
    ((d.getHours() * 60 + d.getMinutes()) * 60 + d.getSeconds()) * 1000 +
    d.getMilliseconds();
  const offsetMs = localMs - clamped;
  const s = d.toString();
  const lpar = s.indexOf("(");
  const rpar = s.lastIndexOf(")");
  const name = lpar !== -1 && rpar > lpar ? s.slice(lpar + 1, rpar) : "";
  return { offsetMs, name };
}

/**
 * Build an exact step-function transition table from Node covering `1890..2085`
 * densely plus boundary windows around every extra year tested.
 */
function buildTransitionTable(extraYears) {
  const DAY = 86_400_000;
  const samplePoints = new Set();

  // Extreme ends
  samplePoints.add(-8.64e15);
  samplePoints.add(8.64e15);

  // Dense sampling every 14 days from 1890 to 2085
  const startDense = Date.UTC(1890, 0, 1);
  const endDense = Date.UTC(2085, 11, 31);
  for (let t = startDense; t <= endDense; t += 14 * DAY) {
    samplePoints.add(t);
  }
  samplePoints.add(endDense);

  // Sample around every extra boundary year (monthly for [y-1, y+1])
  for (const y of extraYears) {
    for (let dy = -1; dy <= 1; dy++) {
      for (let m = 0; m < 12; m++) {
        const d = new Date(0);
        d.setUTCFullYear(y + dy, m, 1);
        d.setUTCHours(0, 0, 0, 0);
        const tv = d.getTime();
        if (!Number.isNaN(tv)) samplePoints.add(tv);
      }
    }
  }

  const pts = Array.from(samplePoints).sort((a, b) => a - b);
  const firstInfo = exactZoneInfo(pts[0]);
  const transitions = [];

  let prevT = pts[0];
  let prevInfo = firstInfo;

  for (let i = 1; i < pts.length; i++) {
    const curT = pts[i];
    const curInfo = exactZoneInfo(curT);
    if (curInfo.offsetMs !== prevInfo.offsetMs || curInfo.name !== prevInfo.name) {
      // Binary search exact transition millisecond if gap <= 45 days; otherwise record at curT
      if (curT - prevT <= 45 * DAY) {
        let lo = prevT;
        let hi = curT;
        while (hi - lo > 1) {
          const mid = lo + Math.floor((hi - lo) / 2);
          const midInfo = exactZoneInfo(mid);
          if (midInfo.offsetMs === prevInfo.offsetMs && midInfo.name === prevInfo.name) {
            lo = mid;
          } else {
            hi = mid;
          }
        }
        const hiInfo = exactZoneInfo(hi);
        transitions.push({ utcMs: hi, offsetMs: hiInfo.offsetMs, name: hiInfo.name });
        prevT = curT;
        prevInfo = curInfo;
        // If another transition happened between hi and curT, record curT too
        if (curInfo.offsetMs !== hiInfo.offsetMs || curInfo.name !== hiInfo.name) {
          transitions.push({ utcMs: curT, offsetMs: curInfo.offsetMs, name: curInfo.name });
        }
      } else {
        transitions.push({ utcMs: curT, offsetMs: curInfo.offsetMs, name: curInfo.name });
        prevT = curT;
        prevInfo = curInfo;
      }
    } else {
      prevT = curT;
    }
  }

  return { init: firstInfo, transitions };
}

function makeUtcExact(y, m, d, H = 0, M = 0, S = 0, ms = 0) {
  const dt = new Date(0);
  dt.setUTCFullYear(y, m, d);
  dt.setUTCHours(H, M, S, ms);
  return dt.getTime();
}

function walkJsFiles(dir, out = []) {
  if (!fs.existsSync(dir)) return out;
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) walkJsFiles(full, out);
    else if (entry.isFile() && entry.name.endsWith(".js")) out.push(full);
  }
  return out;
}

/**
 * Harvest literal Date.parse("..."), new Date("..."), ISO/date string literals in Date/parse,
 * new Date(num), and Date.UTC(num, ...) calls from test262's Date tests.
 */
function harvestTest262() {
  const parseStrings = new Set();
  const utcCalls = [];
  const seenUtc = new Set();
  const dateTimestamps = new Set();
  const files = [...walkJsFiles(TEST262_DATE_DIR), ...walkJsFiles(TEST262_ANNEXB_DIR)];

  const parseRe = /(?:Date\.parse|new\s+Date)\(\s*(['"])([^'"\\\r\n]{1,80})\1\s*\)/g;
  const utcRe = /Date\.UTC\(\s*([+-]?(?:\d+(?:\.\d+)?(?:[eE][+-]?\d+)?|NaN|Infinity)(?:\s*,\s*[+-]?(?:\d+(?:\.\d+)?(?:[eE][+-]?\d+)?|NaN|Infinity)){0,6})\s*\)/g;
  const numDateRe = /new\s+Date\(\s*([+-]?(?:\d+(?:\.\d+)?(?:[eE][+-]?\d+)?|NaN|Infinity))\s*\)/g;
  const isoLitRe = /(['"])([+-]?\d{4,6}-\d{2}(?:-\d{2})?(?:T\d{2}:\d{2}(?::\d{2}(?:\.\d+)?)?(?:Z|[+-]\d{2}:?\d{2})?)?)\1/g;

  for (const file of files) {
    const src = fs.readFileSync(file, "utf8");
    let m;
    while ((m = parseRe.exec(src)) !== null) {
      parseStrings.add(m[2]);
    }
    while ((m = isoLitRe.exec(src)) !== null) {
      parseStrings.add(m[2]);
    }
    while ((m = utcRe.exec(src)) !== null) {
      const rawArgs = m[1].split(",").map((s) => s.trim());
      const key = rawArgs.join(",");
      if (seenUtc.has(key)) continue;
      seenUtc.add(key);
      const nums = rawArgs.map((tok) => {
        if (tok === "NaN") return NaN;
        if (tok === "Infinity" || tok === "+Infinity") return Infinity;
        if (tok === "-Infinity") return -Infinity;
        return Number(tok);
      });
      if (nums.length >= 1 && nums.length <= 7) {
        utcCalls.push(nums);
      }
    }
    while ((m = numDateRe.exec(src)) !== null) {
      const tok = m[1];
      const v = tok === "NaN" ? NaN : tok === "Infinity" || tok === "+Infinity" ? Infinity : tok === "-Infinity" ? -Infinity : Number(tok);
      if (Number.isFinite(v) && Math.abs(v) <= 8.64e15) {
        dateTimestamps.add(v);
      }
    }
  }
  return {
    parseStrings: Array.from(parseStrings),
    utcCalls,
    dateTimestamps: Array.from(dateTimestamps),
  };
}

function runSingleZoneWorker(zoneId) {
  // Deterministic PRNG seeded by zoneId
  let seed = 0x2026_1125_DA7E_0001n;
  for (let i = 0; i < zoneId.length; i++) {
    seed = ((seed * 131n) + BigInt(zoneId.charCodeAt(i))) & 0xffffffffffffffffn;
  }
  function nextU64() {
    seed = (seed + 0x9e3779b97f4a7c15n) & 0xffffffffffffffffn;
    let z = seed;
    z = ((z ^ (z >> 30n)) * 0xbf58476d1ce4e5b9n) & 0xffffffffffffffffn;
    z = ((z ^ (z >> 27n)) * 0x94d049bb133111ebn) & 0xffffffffffffffffn;
    return z ^ (z >> 31n);
  }
  function nextU32() { return Number(nextU64() & 0xffffffffn); }
  function randInt(lo, hi) { return lo + (nextU32() % (hi - lo + 1)); }
  function pick(arr) { return arr[nextU32() % arr.length]; }

  const BOUNDARY_YEARS = [
    -271821, -271820, -100000, -1000, -5, -1, 0, 1, 5, 49, 50, 99, 100, 400, 1000,
    1600, 1800, 1884, 2051, 2100, 2400, 2500, 9999, 10000, 12345, 100000, 275759, 275760,
  ];
  const table = buildTransitionTable(BOUNDARY_YEARS);

  const outBuf = [];
  function emit(line) {
    outBuf.push(line);
    if (outBuf.length >= 2048) {
      process.stdout.write(outBuf.join("\n") + "\n");
      outBuf.length = 0;
    }
  }

  // Emit ZONE table header
  const trEncoded = table.transitions
    .map((tr) => `${tr.utcMs}:${tr.offsetMs}:${encodeHexUtf8(tr.name)}`)
    .join("|");
  emit(`ZONE\t${zoneId}\t${table.init.offsetMs}\t${encodeHexUtf8(table.init.name)}\t${trEncoded}`);

  function row(group, op, payload, expected) {
    emit(`CASE\t${zoneId}\t${group}\t${op}\t${payload}\t${expected}`);
  }

  // =========================================================================
  // 1. Construct from fields: Date.UTC and local new Date(y, m, ...) (~2,200/zone = 8,800 total)
  // =========================================================================
  const specialYears = [-271821, -5, -1, -0.5, 0, 1, 49, 50, 99, 99.9, 100, 1900, 1969, 1970, 1999, 2000, 2020, 2024, 2049, 9999, 10000, 275760, NaN, Infinity, -Infinity];
  const specialMonths = [-13, -1, -0.5, 0, 1, 2, 3, 8, 10, 11, 12, 25, NaN, Infinity];
  const specialDays = [-31, 0, 1, 10, 13, 20, 28, 29, 30, 31, 32, 400, NaN];

  // Date.UTC combinations
  for (let i = 0; i < 650; i++) {
    const y = i < 200 ? pick(specialYears) : randInt(1895, 2048);
    const m = i % 19 === 0 ? undefined : (i < 200 ? pick(specialMonths) : randInt(-2, 14));
    const d = (m === undefined || i % 13 === 0) ? undefined : (i < 200 ? pick(specialDays) : randInt(-2, 33));
    const H = (d === undefined || i % 11 === 0) ? undefined : randInt(-2, 26);
    const M = (H === undefined || i % 7 === 0) ? undefined : randInt(-5, 65);
    const S = (M === undefined || i % 5 === 0) ? undefined : randInt(-5, 65);
    const ms = (S === undefined || i % 3 === 0) ? undefined : randInt(-10, 1010);
    const argsList = [y, m, d, H, M, S, ms];
    let lastDefined = 0;
    for (let k = 0; k < 7; k++) if (argsList[k] !== undefined) lastDefined = k;
    const callArgs = argsList.slice(0, lastDefined + 1);
    const expected = fmtNum(Date.UTC(...callArgs));
    row("construct_utc", "date_utc", argsList.map(fmtArg).join(","), expected);
  }
  // Exact boundary & float arithmetic cases
  for (const callArgs of [
    [275760, 8, 13, 0, 0, 0, 0],
    [275760, 8, 13, 0, 0, 0, 1],
    [-271821, 3, 20, 0, 0, 0, 0],
    [-271821, 3, 20, 0, 0, 0, -1],
    [1970, 0, 1, 1e20, -6e21],
    [1000000, 0, -365242499],
    [2000, 0, 106752348147],
  ]) {
    const padded = [0, 1, 2, 3, 4, 5, 6].map((k) => callArgs[k]);
    row("construct_utc", "date_utc", padded.map(fmtArg).join(","), fmtNum(Date.UTC(...callArgs)));
  }

  // Local new Date(y, m, ...) including DST transitions in America/New_York & Australia/Lord_Howe!
  const dstLocalDates = [
    // NY 2024 spring-forward (Mar 10 02:00 -> 03:00)
    [2024, 2, 10, 1, 30, 0, 0], [2024, 2, 10, 1, 59, 59, 999],
    [2024, 2, 10, 2, 0, 0, 0], [2024, 2, 10, 2, 15, 0, 0],
    [2024, 2, 10, 2, 30, 0, 0], [2024, 2, 10, 2, 59, 59, 999],
    [2024, 2, 10, 3, 0, 0, 0], [2024, 2, 10, 3, 30, 0, 0],
    // NY 2024 fall-back (Nov 3 02:00 -> 01:00)
    [2024, 10, 3, 0, 30, 0, 0], [2024, 10, 3, 0, 59, 59, 999],
    [2024, 10, 3, 1, 0, 0, 0], [2024, 10, 3, 1, 15, 0, 0],
    [2024, 10, 3, 1, 30, 0, 0], [2024, 10, 3, 1, 59, 59, 999],
    [2024, 10, 3, 2, 0, 0, 0], [2024, 10, 3, 2, 30, 0, 0],
    // Lord Howe 2024 fall-back (Apr 7 02:00 -> 01:30)
    [2024, 3, 7, 1, 15, 0, 0], [2024, 3, 7, 1, 29, 59, 999],
    [2024, 3, 7, 1, 30, 0, 0], [2024, 3, 7, 1, 45, 0, 0],
    [2024, 3, 7, 1, 59, 59, 999], [2024, 3, 7, 2, 0, 0, 0],
    // Lord Howe 2024 spring-forward (Oct 6 02:00 -> 02:30)
    [2024, 9, 6, 1, 45, 0, 0], [2024, 9, 6, 1, 59, 59, 999],
    [2024, 9, 6, 2, 0, 0, 0], [2024, 9, 6, 2, 15, 0, 0],
    [2024, 9, 6, 2, 29, 59, 999], [2024, 9, 6, 2, 30, 0, 0],
  ];
  for (const c of dstLocalDates) {
    const d = new Date(c[0], c[1], c[2], c[3], c[4], c[5], c[6]);
    row("construct_local_dst", "date_local", c.map(fmtArg).join(","), fmtNum(d.getTime()));
  }
  for (let i = 0; i < 1200; i++) {
    const y = i < 150 ? pick([0, 49, 50, 99, 100, 1900, 1970, 2000, 2024, 2048, -1, -5, 10000, NaN, Infinity]) : randInt(1900, 2048);
    const m = i < 150 ? pick(specialMonths) : randInt(-2, 14);
    const d = i % 9 === 0 ? undefined : randInt(-2, 33);
    const H = (d === undefined || i % 7 === 0) ? undefined : randInt(-2, 26);
    const M = (H === undefined || i % 5 === 0) ? undefined : randInt(-5, 65);
    const S = (M === undefined || i % 4 === 0) ? undefined : randInt(-5, 65);
    const ms = (S === undefined || i % 3 === 0) ? undefined : randInt(-10, 1010);
    const argsList = [y, m, d, H, M, S, ms];
    let lastDefined = 1;
    for (let k = 2; k < 7; k++) if (argsList[k] !== undefined) lastDefined = k;
    const dt = new Date(...argsList.slice(0, lastDefined + 1));
    row("construct_local", "date_local", argsList.map(fmtArg).join(","), fmtNum(dt.getTime()));
  }

  // =========================================================================
  // 2. Getters (UTC & Local) & Formatters (~3,500/zone = 14,000 total)
  // =========================================================================
  const timestamps = [
    NaN, -0, 0, 1, -1, 999, -999, 1000, -1000, 86400000, -86400000,
    8.64e15, -8.64e15, 8.64e15 - 1, -8.64e15 + 1,
    makeUtcExact(-271821, 3, 20, 0, 0, 0, 0),
    makeUtcExact(-5, 0, 1, 0, 0, 0, 0),
    makeUtcExact(-1, 11, 31, 23, 59, 59, 999),
    makeUtcExact(0, 0, 1, 0, 0, 0, 0),
    makeUtcExact(0, 1, 29, 12, 34, 56, 789), // Year 0 is leap
    makeUtcExact(5, 0, 1, 0, 0, 0, 0),
    makeUtcExact(100, 1, 28, 23, 59, 59, 999),
    makeUtcExact(400, 1, 29, 12, 0, 0, 0),
    makeUtcExact(1900, 1, 28, 23, 59, 59, 999),
    makeUtcExact(1900, 2, 1, 0, 0, 0, 0),
    makeUtcExact(1969, 11, 31, 23, 59, 59, 999),
    makeUtcExact(2000, 1, 29, 0, 0, 0, 0),
    makeUtcExact(9999, 11, 31, 23, 59, 59, 999),
    makeUtcExact(10000, 0, 1, 0, 0, 0, 0),
    makeUtcExact(275760, 8, 13, 0, 0, 0, 0),
  ];
  // Add timestamps around every transition in the zone table (up to 60 transitions)
  const step = Math.max(1, Math.floor(table.transitions.length / 40));
  for (let i = 0; i < table.transitions.length; i += step) {
    const t = table.transitions[i].utcMs;
    if (t >= makeUtcExact(1895, 0, 1) && t <= makeUtcExact(2049, 0, 1)) {
      timestamps.push(t - 3600000, t - 1, t, t + 1, t + 3600000);
    }
  }
  // Add random timestamps in 1895..2049
  const tMin = makeUtcExact(1895, 0, 1);
  const tMax = makeUtcExact(2049, 11, 31);
  for (let i = 0; i < 420; i++) {
    const frac = Number(nextU64() & 0xffffffffn) / 0x100000000;
    timestamps.push(Math.floor(tMin + frac * (tMax - tMin)));
  }

  for (const t of timestamps) {
    const d = new Date(t);
    const tStr = fmtNum(t);
    // All 8 UTC getters in one case
    row("getters_utc", "getters_utc", tStr, [
      d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate(), d.getUTCDay(),
      d.getUTCHours(), d.getUTCMinutes(), d.getUTCSeconds(), d.getUTCMilliseconds(),
    ].map(fmtNum).join(","));

    // All 9 Local calendar/clock getters (incl Annex B getYear)
    row("getters_local", "getters_local", tStr, [
      d.getFullYear(), d.getMonth(), d.getDate(), d.getDay(),
      d.getHours(), d.getMinutes(), d.getSeconds(), d.getMilliseconds(),
      d.getYear(),
    ].map(fmtNum).join(","));

    // getTimezoneOffset separately (V8 truncates pre-1906 sub-minute LMT offsets to integer minutes)
    row("get_tz_offset", "get_tz_offset", tStr, fmtNum(d.getTimezoneOffset()));

    // Formatters
    let isoExp;
    try { isoExp = "OK:" + d.toISOString(); } catch { isoExp = "ERR:RangeError"; }
    row("format", "to_iso", tStr, isoExp);
    const j = d.toJSON();
    row("format", "to_json", tStr, j === null ? "NULL" : "OK:" + j);
    row("format", "to_utc_str", tStr, d.toUTCString());
    row("format", "to_gmt_str", tStr, d.toGMTString());
    row("format", "to_date_str", tStr, d.toDateString());
    row("format", "to_time_str", tStr, d.toTimeString());
    row("format", "to_str", tStr, d.toString());
  }

  // =========================================================================
  // 3. All Setters (UTC & Local + Annex B setYear) (~2,800/zone = 11,200 total)
  // =========================================================================
  const setterBases = [
    NaN, 0, -1,
    makeUtcExact(2023, 0, 31, 12, 30, 45, 500), // Jan 31 non-leap
    makeUtcExact(2024, 1, 29, 23, 59, 59, 999), // Feb 29 leap
    makeUtcExact(2024, 2, 10, 6, 30, 0, 0),     // Near NY spring forward
    makeUtcExact(2024, 10, 3, 4, 30, 0, 0),     // Near NY fall back
    makeUtcExact(2024, 3, 6, 14, 30, 0, 0),     // Near LH fall back
    makeUtcExact(2024, 9, 5, 15, 0, 0, 0),      // Near LH spring forward
    makeUtcExact(1999, 11, 31, 23, 59, 59, 0),
    8.64e15, -8.64e15,
  ];
  // Add 160 random bases in 1900..2048
  for (let i = 0; i < 160; i++) {
    const frac = Number(nextU64() & 0xffffffffn) / 0x100000000;
    setterBases.push(Math.floor(makeUtcExact(1900, 0, 1) + frac * (makeUtcExact(2048, 0, 1) - makeUtcExact(1900, 0, 1))));
  }

  const setterVals = [-50, -1, -0.5, 0, 1, 2, 10, 28, 29, 30, 31, 32, 49, 50, 59, 60, 99, 100, 1000, 2023, 2024, 275761, NaN, Infinity];
  for (let i = 0; i < setterBases.length; i++) {
    const base = setterBases[i];
    const bStr = fmtNum(base);

    // setTime
    const tv1 = pick([base, -0, 0, 1234.9, -1234.9, 8.64e15, 8.64e15 + 1, NaN, Infinity]);
    { const d = new Date(base); row("setters_utc", "set_time", fmtNum(tv1), fmtNum(d.setTime(tv1))); }

    // setMilliseconds / setUTCMilliseconds
    const ms = pick(setterVals);
    { const d = new Date(base); row("setters_local", "set_ms", `${bStr},${fmtNum(ms)}`, fmtNum(d.setMilliseconds(ms))); }
    { const d = new Date(base); row("setters_utc", "set_utc_ms", `${bStr},${fmtNum(ms)}`, fmtNum(d.setUTCMilliseconds(ms))); }

    // setSeconds / setUTCSeconds
    const sec = pick(setterVals);
    const msOpt = i % 2 === 0 ? undefined : pick(setterVals);
    { const d = new Date(base); const r = msOpt === undefined ? d.setSeconds(sec) : d.setSeconds(sec, msOpt); row("setters_local", "set_sec", `${bStr},${fmtNum(sec)},${fmtArg(msOpt)}`, fmtNum(r)); }
    { const d = new Date(base); const r = msOpt === undefined ? d.setUTCSeconds(sec) : d.setUTCSeconds(sec, msOpt); row("setters_utc", "set_utc_sec", `${bStr},${fmtNum(sec)},${fmtArg(msOpt)}`, fmtNum(r)); }

    // setMinutes / setUTCMinutes
    const min = pick(setterVals);
    const secOpt = i % 3 === 0 ? undefined : pick(setterVals);
    const msOpt2 = (secOpt === undefined || i % 2 === 0) ? undefined : pick(setterVals);
    {
      const d = new Date(base);
      const r = secOpt === undefined ? d.setMinutes(min) : (msOpt2 === undefined ? d.setMinutes(min, secOpt) : d.setMinutes(min, secOpt, msOpt2));
      row("setters_local", "set_min", `${bStr},${fmtNum(min)},${fmtArg(secOpt)},${fmtArg(msOpt2)}`, fmtNum(r));
    }
    {
      const d = new Date(base);
      const r = secOpt === undefined ? d.setUTCMinutes(min) : (msOpt2 === undefined ? d.setUTCMinutes(min, secOpt) : d.setUTCMinutes(min, secOpt, msOpt2));
      row("setters_utc", "set_utc_min", `${bStr},${fmtNum(min)},${fmtArg(secOpt)},${fmtArg(msOpt2)}`, fmtNum(r));
    }

    // setHours / setUTCHours
    const hr = i % 5 === 0 ? pick([0, 1, 2, 3, 23, 24]) : pick(setterVals);
    const minOpt = i % 3 === 0 ? undefined : pick([0, 15, 30, 45, 60, -1]);
    const secOpt2 = (minOpt === undefined || i % 2 === 0) ? undefined : pick([0, 30, 59, 60]);
    const msOpt3 = (secOpt2 === undefined || i % 4 === 0) ? undefined : pick([0, 500, 999, 1000]);
    {
      const d = new Date(base);
      const argsL = [hr, minOpt, secOpt2, msOpt3].filter((x) => x !== undefined);
      row("setters_local", "set_hours", `${bStr},${fmtNum(hr)},${fmtArg(minOpt)},${fmtArg(secOpt2)},${fmtArg(msOpt3)}`, fmtNum(d.setHours(...argsL)));
    }
    {
      const d = new Date(base);
      const argsL = [hr, minOpt, secOpt2, msOpt3].filter((x) => x !== undefined);
      row("setters_utc", "set_utc_hours", `${bStr},${fmtNum(hr)},${fmtArg(minOpt)},${fmtArg(secOpt2)},${fmtArg(msOpt3)}`, fmtNum(d.setUTCHours(...argsL)));
    }

    // setDate / setUTCDate
    const dt = pick([-1, 0, 1, 15, 28, 29, 30, 31, 32, 100, NaN]);
    { const d = new Date(base); row("setters_local", "set_date", `${bStr},${fmtNum(dt)}`, fmtNum(d.setDate(dt))); }
    { const d = new Date(base); row("setters_utc", "set_utc_date", `${bStr},${fmtNum(dt)}`, fmtNum(d.setUTCDate(dt))); }

    // setMonth / setUTCMonth
    const mo = pick([-1, 0, 1, 2, 3, 9, 10, 11, 12, 24, NaN]);
    const dtOpt = i % 2 === 0 ? undefined : pick([0, 1, 15, 28, 29, 30, 31, 32]);
    { const d = new Date(base); const r = dtOpt === undefined ? d.setMonth(mo) : d.setMonth(mo, dtOpt); row("setters_local", "set_month", `${bStr},${fmtNum(mo)},${fmtArg(dtOpt)}`, fmtNum(r)); }
    { const d = new Date(base); const r = dtOpt === undefined ? d.setUTCMonth(mo) : d.setUTCMonth(mo, dtOpt); row("setters_utc", "set_utc_month", `${bStr},${fmtNum(mo)},${fmtArg(dtOpt)}`, fmtNum(r)); }

    // setFullYear / setUTCFullYear (including on NaN!)
    const yr = pick([1900, 1970, 2000, 2023, 2024, 2048, -5, 0, 50, 99, 100, 10000, 275760, 275761, NaN, Infinity]);
    const moOpt = i % 3 === 0 ? undefined : pick([0, 1, 2, 10, 11, 12, -1]);
    const dtOpt2 = (moOpt === undefined || i % 2 === 0) ? undefined : pick([0, 1, 15, 29, 31]);
    {
      const d = new Date(base);
      const argsL = [yr, moOpt, dtOpt2].filter((x) => x !== undefined);
      row("setters_local", "set_full_year", `${bStr},${fmtNum(yr)},${fmtArg(moOpt)},${fmtArg(dtOpt2)}`, fmtNum(d.setFullYear(...argsL)));
    }
    {
      const d = new Date(base);
      const argsL = [yr, moOpt, dtOpt2].filter((x) => x !== undefined);
      row("setters_utc", "set_utc_full_year", `${bStr},${fmtNum(yr)},${fmtArg(moOpt)},${fmtArg(dtOpt2)}`, fmtNum(d.setUTCFullYear(...argsL)));
    }

    // Annex B setYear
    const sy = pick([-5, -0.5, 0, 1, 49, 50, 99, 99.9, 100, 124, 2024, NaN, Infinity]);
    { const d = new Date(base); row("setters_local", "set_year", `${bStr},${fmtNum(sy)}`, fmtNum(d.setYear(sy))); }
  }

  // =========================================================================
  // 4. Date.parse: ISO, legacy, invalid, roundtrips (~1,600/zone = 6,400 total)
  // =========================================================================
  const isoStrings = [
    "1970", "1970-01", "1970-01-01", "1970-01-01T00:00", "1970-01-01T00:00:00",
    "1970-01-01T00:00:00.000Z", "1970-01-01T00:00:00.000-00:00", "1970-01-01T00:00:00.000+00:00",
    "2022", "2022-03", "2022-03-01", "2022-03-01Z", "2022-03-01T10:00", "2022-03-01T10:00:00",
    "2022-03-01T10:00:00.1", "2022-03-01T10:00:00.12", "2022-03-01T10:00:00.123",
    "2022-03-01T10:00:00.123456789Z", "2022-03-01t10:00:00z",
    "2022-03-01T24:00Z", "2022-03-01T24:00:00Z", "2022-03-01T24:00:00.000Z",
    "2022-03-01T24:00:00.001Z", "2022-03-01T24:01Z", "2022-03-01T24:00",
    "2022-03-01T10:00+02:00", "2022-03-01T10:00-05:30", "2022-03-01T10:00+0200",
    "2022-03-01T10:00+23:59", "2022-03-01T10:00-23:59", "2022-03-01T10:00+24:00",
    "2022-03-01T10:00+00:60", "2022-03-01T10:60:00Z", "2022-03-01T10:00:60Z",
    "2022-03-01T10:00:00.", "2022-03-01+02:00",
    "+002022-03-01", "+000000-01-01", "-000001-01-01", "-000005-01-01T00:00:00Z",
    "-000000-01-01T00:00Z", "-000000-03-31T00:45Z", "-000000-03-31T01:45",
    "+275760-09-13T00:00:00.000Z", "+275760-09-13T00:00:00.001Z",
    "-271821-04-20T00:00:00.000Z", "-271821-04-19T23:59:59.999Z",
    "2022-02-29", "2022-02-30", "2022-02-31", "2022-02-32", "2022-04-31",
    "2022-00-01", "2022-13-01", "2024-03-10T02:30:00", "2024-11-03T01:30:00",
    "2024-10-06T02:15:00", "2024-04-07T01:45:00",
  ];
  for (const s of isoStrings) {
    row("parse_iso", "parse", encodeHexUtf8(s), fmtNum(Date.parse(s)));
  }

  // Random valid & mutated ISO strings
  for (let i = 0; i < 350; i++) {
    const y = randInt(1900, 2048);
    const m = String(randInt(1, 12)).padStart(2, "0");
    const d = String(randInt(1, 28)).padStart(2, "0");
    const H = String(randInt(0, 23)).padStart(2, "0");
    const M = String(randInt(0, 59)).padStart(2, "0");
    const S = String(randInt(0, 59)).padStart(2, "0");
    const ms = String(randInt(0, 999)).padStart(3, "0");
    const form = i % 7;
    let s;
    if (form === 0) s = `${y}-${m}-${d}`;
    else if (form === 1) s = `${y}-${m}`;
    else if (form === 2) s = `${y}-${m}-${d}T${H}:${M}`;
    else if (form === 3) s = `${y}-${m}-${d}T${H}:${M}:${S}`;
    else if (form === 4) s = `${y}-${m}-${d}T${H}:${M}:${S}.${ms}Z`;
    else if (form === 5) {
      const sign = (i & 1) ? "+" : "-";
      const oh = String(randInt(0, 14)).padStart(2, "0");
      const om = pick(["00", "30", "45"]);
      s = `${y}-${m}-${d}T${H}:${M}:${S}${sign}${oh}:${om}`;
    } else {
      s = `+${String(y).padStart(6, "0")}-${m}-${d}T${H}:${M}:${S}.${ms.slice(0, (i % 3) + 1)}Z`;
    }
    row("parse_iso", "parse", encodeHexUtf8(s), fmtNum(Date.parse(s)));
  }

  // Legacy strings: roundtrips of toString/toUTCString/toDateString + curated formats + invalid strings
  const legacyStrings = [
    "Tue Mar 01 2022 10:00:00 GMT+0100 (CET)",
    "Tue, 01 Mar 2022 10:00:00 GMT",
    "Mar 1, 2022", "March 1, 2022", "1 March 2022 10:00 UTC",
    "2022/03/01 10:00", "2022/03/01 10:00:30", "2022/3/1",
    "03/01/2022", "3/1/2022", "03/01/22", "03/01/00", "03/01/49", "03/01/50", "03/01/99",
    "03/01/0049", "03/01/0050", "03/01", "2022/03", "03/2022",
    "3/1/2022 2:30 PM", "3/1/2022 2:30 AM", "3/1/2022 12:00 AM", "3/1/2022 12:00 PM",
    "3/1/2022 12:30 am", "3/1/2022 12:30 pm", "3/1/2022 0:30 AM", "3/1/2022 0:30 PM",
    "3/1/2022 13:00 PM", "3/1/2022 13:00 AM",
    "Mar 1 2022 10:00:00 UTC", "Mar 1 2022 10:00:00 GMT", "Mar 1 2022 10:00:00 UT",
    "Mar 1 2022 10:00:00 Z", "Mar 1 2022 10:00:00 EST", "Mar 1 2022 10:00:00 EDT",
    "Mar 1 2022 10:00:00 CST", "Mar 1 2022 10:00:00 CDT", "Mar 1 2022 10:00:00 MST",
    "Mar 1 2022 10:00:00 MDT", "Mar 1 2022 10:00:00 PST", "Mar 1 2022 10:00:00 PDT",
    "Mar 1 2022 10:00:00 GMT-05:00", "Mar 1 2022 10:00:00 UTC+0530",
    "Mar 1 2022 10:00:00 GMT+01", "Mar 1 2022 10:00:00 +0200", "Mar 1 2022 10:00:00 -0430",
    "Mar 1 2022 10:00:00 (comment) GMT (nested (c))",
    "Mar 1 2022 10:00:00 (unclosed", "Mar 1 2022 10:00:00 extra)",
    "2022-03-01 10:00:00", "2022-3-1", "2022-03-1", "03-01-2022",
    " 2022-03-01 ", "Tue Mar 01 2022", "March 2022", "2022 Mar 1",
    "1-Mar-2022", "01-Mar-22", "Sept 1, 2022", "Sep 1, 2022", "Mon Mar 01 2022",
    "Sat, 01 Jan 0005 00:00:00 GMT", "Sat, 01 Jan 10000 00:00:00 GMT",
    "Sun, 01 Jan -0005 00:00:00 GMT",
    "", "   ", "Invalid Date", "foo", "Mar 1st, 2022", "2022-03-01T10:00:00 GMT",
    "2022/13/01", "2022/00/01", "2022/01/32", "2022/01/00",
    "Jan 1 2022 25:00:00", "Jan 1 2022 10:60:00", "Jan 1 2022 10:00:60",
    "Jan 1 2022 10:00:00 GMT+2500", "Jan 1 2022 10:00:00 GMT+0060",
    "Jan Feb 1 2022", "Mon Tue Jan 1 2022", "Jan 1 2022 AM",
  ];
  for (const s of legacyStrings) {
    row("parse_legacy", "parse", encodeHexUtf8(s), fmtNum(Date.parse(s)));
  }

  // Round-trip `toString()`, `toUTCString()`, `toDateString()`, `toISOString()` on 150 dates
  for (let i = 0; i < 150; i++) {
    const frac = Number(nextU64() & 0xffffffffn) / 0x100000000;
    const t = Math.floor(makeUtcExact(1900, 0, 1) + frac * (makeUtcExact(2048, 0, 1) - makeUtcExact(1900, 0, 1)));
    const d = new Date(t);
    for (const s of [d.toString(), d.toUTCString(), d.toDateString(), d.toISOString()]) {
      row("parse_roundtrip", "parse", encodeHexUtf8(s), fmtNum(Date.parse(s)));
    }
  }

  // Random legacy dates across all 12 months, weekdays, AM/PM, TZ abbrevs, two-digit years
  const monthsShort = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
  const monthsLong = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
  const wdays = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
  const tzTags = ["", " GMT", " UTC", " UT", " Z", " EST", " EDT", " CST", " CDT", " MST", " MDT", " PST", " PDT", " GMT+0530", " GMT-0400 (EDT)", " +0100"];
  for (let i = 0; i < 400; i++) {
    const y = i % 5 === 0 ? randInt(0, 99) : randInt(1900, 2048);
    const mIdx = randInt(0, 11);
    const d = randInt(1, 28);
    const H = randInt(0, 23);
    const M = String(randInt(0, 59)).padStart(2, "0");
    const S = String(randInt(0, 59)).padStart(2, "0");
    const tzTag = pick(tzTags);
    const form = i % 6;
    let s;
    if (form === 0) s = `${monthsShort[mIdx]} ${d}, ${y}`;
    else if (form === 1) s = `${d} ${monthsLong[mIdx]} ${y} ${String(H).padStart(2, "0")}:${M}${tzTag}`;
    else if (form === 2) s = `${mIdx + 1}/${d}/${String(y).padStart(2, "0")}`;
    else if (form === 3) {
      const h12 = (H % 12) || 12;
      const ap = H < 12 ? "AM" : "PM";
      s = `${mIdx + 1}/${d}/${y < 100 ? y + 2000 : y} ${h12}:${M}:${S} ${ap}${tzTag}`;
    } else if (form === 4) {
      const yFull = y < 100 ? y + 2000 : y;
      s = `${yFull}/${String(mIdx + 1).padStart(2, "0")}/${String(d).padStart(2, "0")} ${String(H).padStart(2, "0")}:${M}:${S}${tzTag}`;
    } else {
      s = `${pick(wdays)}, ${String(d).padStart(2, "0")} ${monthsShort[mIdx]} ${y < 100 ? y + 1950 : y} ${String(H).padStart(2, "0")}:${M}:${S}${tzTag}`;
    }
    row("parse_legacy_rand", "parse", encodeHexUtf8(s), fmtNum(Date.parse(s)));
  }

  // =========================================================================
  // 5. Harvested test262 Date cases
  // =========================================================================
  const harvested = harvestTest262();
  for (const s of harvested.parseStrings) {
    row("test262_parse", "parse", encodeHexUtf8(s), fmtNum(Date.parse(s)));
  }
  for (const callArgs of harvested.utcCalls) {
    const padded = [0, 1, 2, 3, 4, 5, 6].map((k) => callArgs[k]);
    row("test262_utc", "date_utc", padded.map(fmtArg).join(","), fmtNum(Date.UTC(...callArgs)));
  }
  for (const ts of harvested.dateTimestamps) {
    const d = new Date(ts);
    // Test TimeClip on the raw test262 numeric literal (including fractional ms like -6.54321)
    row("test262_timeclip", "set_time", fmtNum(ts), fmtNum(d.getTime()));
    const clippedStr = fmtNum(d.getTime());
    row("test262_getters", "getters_utc", clippedStr, [
      d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate(), d.getUTCDay(),
      d.getUTCHours(), d.getUTCMinutes(), d.getUTCSeconds(), d.getUTCMilliseconds(),
    ].map(fmtNum).join(","));
    let isoExp;
    try { isoExp = "OK:" + d.toISOString(); } catch { isoExp = "ERR:RangeError"; }
    row("test262_format", "to_iso", clippedStr, isoExp);
    row("test262_format", "to_utc_str", clippedStr, d.toUTCString());
  }

  if (outBuf.length > 0) {
    process.stdout.write(outBuf.join("\n") + "\n");
  }
}
