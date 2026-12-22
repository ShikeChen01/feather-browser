#!/usr/bin/env node
/**
 * Feather Browser v1.5.0 — Comprehensive Cross-Platform Benchmark & Verification Suite
 *
 * Zero third-party dependencies: uses Node.js 22+ built-ins only (`node:http`,
 * `node:net`, `node:crypto`, `node:zlib`, `node:fs`, `node:os`, `node:path`,
 * `node:child_process`, native `WebSocket` and `fetch`).
 *
 * Four-pillar evaluation (Feather Browser v1.5.0 vs Google Chrome):
 *   Pillar 1 — Functional & Browser Capability Matrix (12 Web Platform + 16 CDP v1.5)
 *   Pillar 2 — AI Agent End-to-End Workflow & Cold-Start Latency (median of --runs)
 *   Pillar 3 — Fleet Density & Horizontal Tab Scaling (OS process-tree RAM + binary size)
 *   Pillar 4 — Real-World Web Archetype Parity & Performance (5 deterministic archetypes)
 *   + Optional MCP Server smoke test integration (`smoke` + `smoke:compat`)
 *
 * Usage:
 *   node tools/benchmark-suite.mjs [options]
 *     --out <path>          JSON report path (default: target/benchmark-suite-report.json)
 *     --md <path>           Optional Markdown summary output path
 *     --feather-bin <path>  Path to feather binary (auto-detected if omitted)
 *     --chrome-bin <path>   Path to Chrome/Chromium binary (auto-detected; optional)
 *     --tabs <csv>          Tab counts for scaling bench (default: 1,5,10,25; max 50)
 *     --runs <n>            Latency median runs (default: 3)
 *     --skip-mcp            Skip mcp/ smoke suite integration
 *     --no-sandbox          Forward --no-sandbox to Chrome (and Feather on Linux/macOS)
 */

import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import { createServer } from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { deflateSync, inflateSync } from 'node:zlib';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, '..');

// ---------------------------------------------------------------------------
// 0. CLI Parsing & Utilities
// ---------------------------------------------------------------------------

function parseArgs(argv) {
  const opts = {
    out: path.join(REPO_ROOT, 'target', 'benchmark-suite-report.json'),
    md: null,
    featherBin: null,
    chromeBin: null,
    tabs: [1, 5, 10, 25],
    runs: 3,
    skipMcp: false,
    noSandbox: false,
    help: false,
  };

  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const next = () => {
      if (i + 1 >= argv.length) throw new Error(`Missing value for ${a}`);
      return argv[++i];
    };
    if (a === '--help' || a === '-h') opts.help = true;
    else if (a === '--out') opts.out = path.resolve(next());
    else if (a.startsWith('--out=')) opts.out = path.resolve(a.slice(6));
    else if (a === '--md') opts.md = path.resolve(next());
    else if (a.startsWith('--md=')) opts.md = path.resolve(a.slice(5));
    else if (a === '--feather-bin') opts.featherBin = path.resolve(next());
    else if (a.startsWith('--feather-bin=')) opts.featherBin = path.resolve(a.slice(14));
    else if (a === '--chrome-bin') opts.chromeBin = path.resolve(next());
    else if (a.startsWith('--chrome-bin=')) opts.chromeBin = path.resolve(a.slice(13));
    else if (a === '--tabs' || a.startsWith('--tabs=')) {
      const raw = a === '--tabs' ? next() : a.slice(7);
      const parsed = raw
        .split(',')
        .map((s) => Number(s.trim()))
        .filter((n) => Number.isInteger(n) && n >= 1 && n <= 50);
      const uniqueSorted = [...new Set(parsed)].sort((x, y) => x - y);
      if (uniqueSorted.length === 0) {
        throw new Error(`Invalid --tabs value "${raw}" (expected comma-separated integers 1..50)`);
      }
      opts.tabs = uniqueSorted;
    } else if (a === '--runs' || a.startsWith('--runs=')) {
      const raw = a === '--runs' ? next() : a.slice(7);
      const n = Number(raw);
      if (!Number.isInteger(n) || n < 1 || n > 20) {
        throw new Error(`Invalid --runs value "${raw}" (expected integer 1..20)`);
      }
      opts.runs = n;
    } else if (a === '--skip-mcp') opts.skipMcp = true;
    else if (a === '--no-sandbox') opts.noSandbox = true;
    else throw new Error(`Unknown CLI argument: ${a}`);
  }
  return opts;
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const round1 = (n) => (typeof n === 'number' && Number.isFinite(n) ? Math.round(n * 10) / 10 : null);
const round2 = (n) => (typeof n === 'number' && Number.isFinite(n) ? Math.round(n * 100) / 100 : null);
const toMB = (bytes) => round2(bytes / (1024 * 1024));

function median(values) {
  const nums = values.filter((v) => typeof v === 'number' && Number.isFinite(v)).sort((a, b) => a - b);
  if (nums.length === 0) return null;
  const mid = Math.floor(nums.length / 2);
  return nums.length % 2 === 1 ? nums[mid] : (nums[mid - 1] + nums[mid]) / 2;
}

function getFreePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.unref();
    srv.on('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const { port } = srv.address();
      srv.close(() => resolve(port));
    });
  });
}

function detectFeatherBin(explicit) {
  if (explicit) return fs.existsSync(explicit) ? explicit : null;
  const isWin = process.platform === 'win32';
  const candidates = [
    process.env.FEATHER_BIN,
    path.join(REPO_ROOT, 'target', 'release', isWin ? 'feather.exe' : 'feather'),
    path.join(REPO_ROOT, 'dist', 'Feather', isWin ? 'feather.exe' : 'feather'),
    path.join(REPO_ROOT, 'target', 'debug', isWin ? 'feather.exe' : 'feather'),
  ].filter(Boolean);
  return candidates.find((p) => fs.existsSync(p)) ?? null;
}

function detectChromeBin(explicit) {
  if (explicit) return fs.existsSync(explicit) ? explicit : null;
  const candidates = [process.env.CHROME_BIN];
  if (process.platform === 'win32') {
    candidates.push(
      'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe',
      'C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe',
      path.join(process.env.LOCALAPPDATA ?? '', 'Google', 'Chrome', 'Application', 'chrome.exe'),
      'C:\\Program Files\\Chromium\\Application\\chrome.exe',
    );
  } else if (process.platform === 'darwin') {
    candidates.push(
      '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
      '/Applications/Chromium.app/Contents/MacOS/Chromium',
    );
  } else {
    candidates.push(
      '/usr/bin/google-chrome',
      '/usr/bin/google-chrome-stable',
      '/usr/bin/chromium',
      '/usr/bin/chromium-browser',
      '/snap/bin/chromium',
    );
  }
  return candidates.filter(Boolean).find((p) => fs.existsSync(p)) ?? null;
}

function getDirSizeBytes(dirPath, maxDepth = 5) {
  let total = 0;
  function walk(cur, depth) {
    if (depth > maxDepth) return;
    let entries;
    try {
      entries = fs.readdirSync(cur, { withFileTypes: true });
    } catch {
      return;
    }
    for (const ent of entries) {
      if (ent.isSymbolicLink()) continue;
      const full = path.join(cur, ent.name);
      if (ent.isDirectory()) {
        walk(full, depth + 1);
      } else if (ent.isFile()) {
        try {
          total += fs.statSync(full).size;
        } catch {}
      }
    }
  }
  walk(dirPath, 0);
  return total;
}

function measureBinaryFootprint(featherBin, chromeBin) {
  const featherBytes = featherBin && fs.existsSync(featherBin) ? fs.statSync(featherBin).size : 0;
  const feather = {
    feather_bin_path: featherBin,
    feather_bin_mb: toMB(featherBytes),
    total_mb: toMB(featherBytes),
    runtime_note:
      process.platform === 'win32'
        ? 'Single native Win32 binary; uses OS pre-installed WebView2 Runtime'
        : 'Lightweight native host driving system Chromium runtime',
  };

  let chrome = null;
  if (chromeBin && fs.existsSync(chromeBin)) {
    let installDir = path.dirname(chromeBin);
    if (process.platform === 'darwin') {
      const appIdx = chromeBin.indexOf('.app');
      if (appIdx > 0) installDir = chromeBin.slice(0, appIdx + 4);
    } else if (process.platform === 'linux') {
      try {
        installDir = path.dirname(fs.realpathSync(chromeBin));
      } catch {}
    }
    const dirBytes = getDirSizeBytes(installDir, 6);
    chrome = {
      install_dir: installDir,
      total_mb: toMB(dirBytes),
    };
  }
  return { feather, chrome };
}

// ---------------------------------------------------------------------------
// 1. Pure-Node PNG Encoder & Decoder (Non-Uniform Pixel Verification)
// ---------------------------------------------------------------------------

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = (c & 1) ? (0xedb88320 ^ (c >>> 1)) : (c >>> 1);
    table[n] = c >>> 0;
  }
  return table;
})();

function crc32(buf) {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i++) c = CRC_TABLE[(c ^ buf[i]) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

function pngChunk(type, data) {
  const typeBuf = Buffer.from(type, 'ascii');
  const lenBuf = Buffer.alloc(4);
  lenBuf.writeUInt32BE(data.length, 0);
  const body = Buffer.concat([typeBuf, data]);
  const crcBuf = Buffer.alloc(4);
  crcBuf.writeUInt32BE(crc32(body), 0);
  return Buffer.concat([lenBuf, body, crcBuf]);
}

function createDeterministicPng(width = 64, height = 64) {
  const sig = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8;
  ihdr[9] = 6; // RGBA
  const stride = 1 + width * 4;
  const raw = Buffer.alloc(stride * height);
  for (let y = 0; y < height; y++) {
    const off = y * stride;
    raw[off] = 0;
    for (let x = 0; x < width; x++) {
      const px = off + 1 + x * 4;
      const checker = ((x >> 3) + (y >> 3)) & 1;
      raw[px] = checker ? 20 : 245;
      raw[px + 1] = checker ? 184 : 158;
      raw[px + 2] = checker ? 166 : 11;
      raw[px + 3] = 255;
    }
  }
  return Buffer.concat([
    sig,
    pngChunk('IHDR', ihdr),
    pngChunk('IDAT', deflateSync(raw)),
    pngChunk('IEND', Buffer.alloc(0)),
  ]);
}

function paethPredictor(a, b, c) {
  const p = a + b - c;
  const pa = Math.abs(p - a);
  const pb = Math.abs(p - b);
  const pc = Math.abs(p - c);
  if (pa <= pb && pa <= pc) return a;
  if (pb <= pc) return b;
  return c;
}

/**
 * Validates PNG signature, IHDR geometry, and decompresses IDAT scanlines
 * to verify non-uniform pixel content (>1 unique color). Zero third-party deps.
 */
function inspectPngBuffer(buf) {
  const PNG_SIG = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  if (!Buffer.isBuffer(buf) || buf.length < 33 || !buf.subarray(0, 8).equals(PNG_SIG)) {
    return { valid: false, reason: 'Invalid PNG signature', width: 0, height: 0, uniqueColors: 0, bytes: buf?.length ?? 0 };
  }

  let offset = 8;
  let width = 0;
  let height = 0;
  let bitDepth = 0;
  let colorType = 0;
  const idatChunks = [];

  while (offset + 8 <= buf.length) {
    const len = buf.readUInt32BE(offset);
    const type = buf.subarray(offset + 4, offset + 8).toString('ascii');
    const dataStart = offset + 8;
    const dataEnd = dataStart + len;
    if (dataEnd + 4 > buf.length) break;
    if (type === 'IHDR' && len >= 13) {
      width = buf.readUInt32BE(dataStart);
      height = buf.readUInt32BE(dataStart + 4);
      bitDepth = buf[dataStart + 8];
      colorType = buf[dataStart + 9];
    } else if (type === 'IDAT') {
      idatChunks.push(buf.subarray(dataStart, dataEnd));
    } else if (type === 'IEND') {
      break;
    }
    offset = dataEnd + 4;
  }

  if (width <= 0 || height <= 0 || idatChunks.length === 0) {
    return { valid: false, reason: 'Missing IHDR/IDAT', width, height, uniqueColors: 0, bytes: buf.length };
  }

  let raw;
  try {
    raw = inflateSync(Buffer.concat(idatChunks));
  } catch (err) {
    return { valid: false, reason: `IDAT inflate failed: ${err.message}`, width, height, uniqueColors: 0, bytes: buf.length };
  }

  const channelsMap = { 0: 1, 2: 3, 3: 1, 4: 2, 6: 4 };
  const channels = channelsMap[colorType] ?? 4;
  const bpp = Math.max(1, Math.ceil((bitDepth * channels) / 8));
  const rowBytes = Math.ceil((width * bitDepth * channels) / 8);
  const stride = 1 + rowBytes;

  if (raw.length < stride * height) {
    const sampleSet = new Set();
    const step = Math.max(1, Math.floor(raw.length / 4000));
    for (let i = 0; i < raw.length; i += step) sampleSet.add(raw[i]);
    return {
      valid: sampleSet.size > 1,
      width,
      height,
      uniqueColors: sampleSet.size,
      bytes: buf.length,
    };
  }

  const prevRow = new Uint8Array(rowBytes);
  const curRow = new Uint8Array(rowBytes);
  const colors = new Set();
  const yStep = Math.max(1, Math.floor(height / 120));
  const xStep = Math.max(1, Math.floor(width / 160));

  for (let y = 0; y < height; y++) {
    const fOff = y * stride;
    const filter = raw[fOff];
    for (let i = 0; i < rowBytes; i++) {
      const xByte = raw[fOff + 1 + i];
      const a = i >= bpp ? curRow[i - bpp] : 0;
      const b = prevRow[i];
      const c = i >= bpp ? prevRow[i - bpp] : 0;
      let val;
      if (filter === 0) val = xByte;
      else if (filter === 1) val = (xByte + a) & 0xff;
      else if (filter === 2) val = (xByte + b) & 0xff;
      else if (filter === 3) val = (xByte + ((a + b) >> 1)) & 0xff;
      else if (filter === 4) val = (xByte + paethPredictor(a, b, c)) & 0xff;
      else val = xByte;
      curRow[i] = val;
    }

    if (y % yStep === 0 && bitDepth === 8) {
      for (let x = 0; x < width; x += xStep) {
        const p = x * bpp;
        const key = channels >= 3
          ? (curRow[p] << 16) | (curRow[p + 1] << 8) | curRow[p + 2]
          : curRow[p];
        colors.add(key);
        if (colors.size >= 512) break;
      }
    }
    prevRow.set(curRow);
    if (colors.size >= 512) break;
  }

  return {
    valid: colors.size > 1,
    width,
    height,
    uniqueColors: colors.size,
    bytes: buf.length,
  };
}

// ---------------------------------------------------------------------------
// 2. Deterministic Local HTTP + RFC 6455 WebSocket Server
// ---------------------------------------------------------------------------

function buildCapabilityPageHtml() {
  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>Feather Capability Matrix</title>
  <style>
    * { box-sizing: border-box; }
    body { margin: 0; padding: 16px; font-family: system-ui, sans-serif; background: #f8fafc; color: #0f172a; }
    header { display: flex; justify-content: space-between; align-items: center; background: #0f172a; color: #f8fafc; padding: 12px 16px; border-radius: 6px; margin-bottom: 12px; }
    #bench-flex { display: flex; gap: 12px; width: 420px; padding: 8px; background: #e0f2fe; margin-bottom: 12px; }
    .flex-item { width: 120px; height: 44px; background: #0284c7; color: #fff; padding: 8px; }
    #bench-grid { display: grid; grid-template-columns: 160px 160px; gap: 10px; width: 350px; padding: 8px; background: #fef3c7; margin-bottom: 12px; }
    .grid-item { height: 42px; background: #d97706; color: #fff; padding: 8px; }
    .row { display: flex; gap: 16px; align-items: center; margin-bottom: 12px; }
    button { padding: 6px 12px; background: #0f766e; color: #fff; border: none; border-radius: 4px; cursor: pointer; }
    input, select { padding: 5px 8px; border: 1px solid #94a3b8; border-radius: 4px; }
  </style>
</head>
<body>
  <header>
    <h1 id="page-title" style="margin:0;font-size:18px;">Feather Browser v1.5.0 Capability Fixture</h1>
    <nav><a id="next-link" href="/next" style="color:#38bdf8;">Next Page</a></nav>
  </header>

  <section id="bench-flex">
    <div class="flex-item" id="flex-1">Flex 1</div>
    <div class="flex-item" id="flex-2">Flex 2</div>
    <div class="flex-item" id="flex-3">Flex 3</div>
  </section>

  <section id="bench-grid">
    <div class="grid-item" id="grid-1">Grid 1</div>
    <div class="grid-item" id="grid-2">Grid 2</div>
    <div class="grid-item" id="grid-3">Grid 3</div>
    <div class="grid-item" id="grid-4">Grid 4</div>
  </section>

  <div class="row">
    <canvas id="bench-canvas" width="120" height="60" style="border:1px solid #334155;"></canvas>
    <svg id="bench-svg" width="120" height="60" viewBox="0 0 120 60" xmlns="http://www.w3.org/2000/svg">
      <rect x="2" y="2" width="116" height="56" rx="8" fill="#1e293b" />
      <circle cx="36" cy="30" r="16" fill="#2dd4bf" />
      <circle cx="84" cy="30" r="16" fill="#fbbf24" />
    </svg>
    <img id="bench-logo" src="/logo.png" width="64" height="64" alt="logo">
  </div>

  <div id="dom-sandbox" data-initial="yes" class="box">
    <p class="item">Item A</p>
    <p class="item">Item B</p>
  </div>

  <div id="shadow-mount"></div>

  <form id="bench-form" style="margin:12px 0;display:flex;gap:8px;flex-wrap:wrap;align-items:center;">
    <input id="form-text" name="q" type="text" value="">
    <select id="form-select" name="tier">
      <option value="free">Free</option>
      <option value="pro">Pro</option>
      <option value="enterprise">Enterprise</option>
    </select>
    <label><input id="form-check" type="checkbox"> Agree</label>
    <label><input id="form-radio-a" name="plan" type="radio" value="a" checked> Plan A</label>
    <label><input id="form-radio-b" name="plan" type="radio" value="b"> Plan B</label>
    <button id="form-submit" type="submit">Submit</button>
  </form>
  <div id="form-out">not-submitted</div>

  <div style="margin:12px 0;display:flex;gap:10px;align-items:center;">
    <input id="key-input" type="text" placeholder="Type here">
    <input id="file-input" type="file">
    <button id="click-target" type="button">Click Target</button>
    <span id="click-out">idle</span>
  </div>

  <div style="margin:12px 0;display:flex;gap:10px;align-items:center;">
    <button id="btn-confirm" type="button">Run Confirm</button>
    <button id="btn-prompt" type="button">Run Prompt</button>
    <span id="dialog-out">none</span>
  </div>

  <iframe id="bench-iframe" src="/iframe-child" width="360" height="90" style="border:1px solid #cbd5e1;"></iframe>

  <script>
    window.__formSubmitted = null;
    document.getElementById('bench-form').addEventListener('submit', function(e) {
      e.preventDefault();
      window.__formSubmitted = {
        text: document.getElementById('form-text').value,
        select: document.getElementById('form-select').value,
        checked: document.getElementById('form-check').checked,
        radio: document.querySelector('input[name="plan"]:checked')?.value || null,
      };
      document.getElementById('form-out').textContent = JSON.stringify(window.__formSubmitted);
    });
    document.getElementById('click-target').addEventListener('click', function() {
      document.getElementById('click-out').textContent = 'clicked-ok';
    });
    document.getElementById('btn-confirm').addEventListener('click', function() {
      var res = window.confirm('Confirm benchmark action?');
      document.getElementById('dialog-out').textContent = 'confirm:' + String(res);
    });
    document.getElementById('btn-prompt').addEventListener('click', function() {
      var res = window.prompt('Enter agent name:', 'default');
      document.getElementById('dialog-out').textContent = 'prompt:' + String(res);
    });
  </script>
</body>
</html>`;
}

function buildIframeChildHtml() {
  return `<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>Iframe Child</title></head>
<body style="margin:8px;font-family:sans-serif;background:#ecfeff;">
  <p id="frame-text">Inside same-origin iframe</p>
  <button id="frame-btn" type="button" onclick="document.getElementById('frame-out').textContent='frame-clicked'">Frame Click</button>
  <span id="frame-out">frame-idle</span>
</body>
</html>`;
}

function buildAgentWorkflowHtml() {
  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>AI Agent Workflow Target</title>
  <style>
    body { margin: 0; padding: 20px; font-family: system-ui, sans-serif; background: #f1f5f9; color: #0f172a; }
    .card { background: #fff; border: 1px solid #cbd5e1; border-radius: 8px; padding: 16px; margin-bottom: 14px; }
    .hero { background: #0f172a; color: #f8fafc; padding: 16px; border-radius: 8px; margin-bottom: 14px; display: flex; justify-content: space-between; align-items: center; }
    .badge { background: #0d9488; color: #fff; padding: 4px 10px; border-radius: 12px; font-size: 12px; }
    table { width: 100%; border-collapse: collapse; margin-top: 8px; }
    th, td { border: 1px solid #e2e8f0; padding: 6px 10px; text-align: left; }
    th { background: #e2e8f0; }
  </style>
</head>
<body>
  <div class="hero">
    <div>
      <h1 style="margin:0 0 4px 0;font-size:20px;">Agent Ops Portal</h1>
      <p style="margin:0;color:#94a3b8;">Deterministic 7-step AI browser agent benchmark fixture</p>
    </div>
    <span class="badge">v1.5.0 Live</span>
  </div>
  <nav class="card" style="display:flex;gap:14px;">
    <a href="/archetype/tech_docs">Docs</a>
    <a href="/archetype/news_editorial">News</a>
    <a href="/archetype/ecommerce_catalog">Catalog</a>
    <a href="/archetype/spa_dashboard">Metrics</a>
    <a href="/archetype/large_data_table">Ledger</a>
  </nav>
  <section class="card">
    <h2 style="margin-top:0;">Order Dispatch Form</h2>
    <form id="wf-form" style="display:flex;gap:10px;flex-wrap:wrap;align-items:center;">
      <input id="wf-query" name="query" type="text" placeholder="Order ID">
      <select id="wf-priority" name="priority">
        <option value="standard">Standard</option>
        <option value="urgent">Urgent</option>
      </select>
      <button id="wf-submit" type="submit">Dispatch</button>
    </form>
    <p id="wf-status">Awaiting agent submission</p>
  </section>
  <section class="card">
    <h2 style="margin-top:0;">Inventory Snapshot</h2>
    <table>
      <thead><tr><th>SKU</th><th>Item</th><th>Qty</th><th>Status</th></tr></thead>
      <tbody>
        <tr><td>SKU-101</td><td>Edge Compute Node</td><td>42</td><td>Ready</td></tr>
        <tr><td>SKU-102</td><td>Low-RAM Browser Pod</td><td>250</td><td>Active</td></tr>
        <tr><td>SKU-103</td><td>Feather Agent Host</td><td>1000</td><td>Verified</td></tr>
      </tbody>
    </table>
  </section>
  <script>
    document.getElementById('wf-form').addEventListener('submit', function(e) {
      e.preventDefault();
      var q = document.getElementById('wf-query').value;
      var p = document.getElementById('wf-priority').value;
      document.getElementById('wf-status').textContent = 'dispatched:' + q + ':' + p;
    });
  </script>
</body>
</html>`;
}

function buildBenchTabHtml(tabIndex) {
  const cards = [];
  for (let i = 0; i < 20; i++) {
    const hue = (tabIndex * 37 + i * 19) % 360;
    cards.push(
      `<article class="card" data-idx="${i}">` +
      `<h3 class="card-title">Tab ${tabIndex} Card ${i}</h3>` +
      `<p class="card-body">Deterministic fleet workload item #${i} rendered on tab ${tabIndex}.</p>` +
      `<span class="pill" style="background:hsl(${hue},65%,42%)">Tag ${i}</span>` +
      `</article>`,
    );
  }
  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>Fleet Tab ${tabIndex}</title>
  <style>
    * { box-sizing: border-box; }
    body { margin: 0; padding: 12px; font-family: sans-serif; background: #f8fafc; color: #0f172a; }
    .top { display: flex; justify-content: space-between; align-items: center; padding: 8px 12px; background: #1e293b; color: #f8fafc; margin-bottom: 10px; }
    .grid { display: grid; grid-template-columns: repeat(4, 1fr); gap: 8px; margin-bottom: 10px; }
    .card { background: #fff; border: 1px solid #cbd5e1; padding: 8px; border-radius: 4px; }
    .card-title { margin: 0 0 4px 0; font-size: 13px; }
    .card-body { margin: 0 0 6px 0; font-size: 11px; color: #475569; }
    .pill { display: inline-block; padding: 2px 6px; font-size: 10px; color: #fff; border-radius: 3px; }
    .foot { display: flex; gap: 12px; align-items: center; padding: 8px; background: #e2e8f0; }
  </style>
</head>
<body>
  <header class="top">
    <strong>Fleet Benchmark Tab ${tabIndex}</strong>
    <nav><a href="/tab/${(tabIndex + 1) % 50}" style="color:#38bdf8;">Next</a></nav>
  </header>
  <main class="grid">${cards.join('')}</main>
  <footer class="foot">
    <img src="/logo.png?tab=${tabIndex}" width="48" height="48" alt="logo">
    <svg width="64" height="40" viewBox="0 0 64 40" xmlns="http://www.w3.org/2000/svg">
      <rect x="2" y="2" width="60" height="36" rx="4" fill="#0ea5e9" />
      <circle cx="32" cy="20" r="10" fill="#fde047" />
    </svg>
    <canvas id="bench-canvas" width="160" height="48"></canvas>
  </footer>
  <script>
    (function() {
      var c = document.getElementById('bench-canvas');
      var g = c.getContext('2d');
      g.fillStyle = '#0f172a';
      g.fillRect(0, 0, 160, 48);
      g.fillStyle = '#2dd4bf';
      g.fillRect(8 + (${tabIndex % 16} * 4), 8, 48, 32);
      var records = [];
      for (var i = 0; i < 64; i++) {
        records.push({ id: 't-${tabIndex}-' + i, score: (i * 31 + ${tabIndex}) % 997, payload: 'x'.repeat(120) });
      }
      window.__tabState = { tabIndex: ${tabIndex}, count: records.length, nodes: document.getElementsByTagName('*').length };
      window.__tabReady = true;
    })();
  </script>
</body>
</html>`;
}

// --- Pillar 4: 5 Deterministic Real-World Archetypes ---

function buildArchetypeTechDocs() {
  const navLinks = [
    'Getting Started', 'Architecture', 'Memory Tuning', 'CDP Protocol', 'Fetch Interception',
    'PDF Printing', 'Emulation API', 'Tracker Blocker', 'Auto-Hibernate', 'MCP Integration',
    'CLI Reference', 'Troubleshooting', 'Release Notes', 'Migration Guide',
  ];
  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>Feather Docs — Developer Portal</title>
  <style>
    * { box-sizing: border-box; }
    body { margin: 0; font-family: system-ui, sans-serif; background: #ffffff; color: #0f172a; display: flex; min-height: 100vh; }
    aside { width: 240px; background: #0f172a; color: #e2e8f0; padding: 20px; flex-shrink: 0; }
    aside a { display: block; color: #94a3b8; text-decoration: none; padding: 6px 0; font-size: 14px; }
    main { flex: 1; padding: 28px 36px; max-width: 880px; }
    pre { background: #1e293b; color: #e2e8f0; padding: 14px; border-radius: 6px; overflow-x: auto; font-family: monospace; font-size: 13px; }
    .callout { background: #f0fdfa; border-left: 4px solid #0d9488; padding: 12px 16px; margin: 16px 0; }
    input[type="search"] { width: 100%; padding: 8px 10px; border-radius: 6px; border: 1px solid #334155; background: #1e293b; color: #fff; margin-bottom: 14px; }
  </style>
</head>
<body>
  <aside>
    <h2 style="margin-top:0;color:#2dd4bf;">Feather Docs</h2>
    <input type="search" id="docs-search" placeholder="Search documentation...">
    <nav aria-label="Sidebar">
      ${navLinks.map((n, i) => `<a href="#sec-${i}">${n}</a>`).join('\n      ')}
    </nav>
  </aside>
  <main>
    <h1>Feather Browser v1.5.0 Reference</h1>
    <p>Feather pairs a native Win32/Unix low-RAM browser host with 100% Chromium web compatibility, built-in 4,805-host tracker blocking, and full CDP parity for desktop users and AI agents.</p>
    <div class="callout">
      <strong>Performance Note:</strong> Feather ships as a ~1 MB native executable, enforces strict memory tuning and auto-hibernation, and eliminates background telemetry bloat.
    </div>
    <h2 id="sec-0">1. Quick Start Headless Session</h2>
    <p>Launch Feather in headless mode on any loopback port and attach via CDP or the official Model Context Protocol server.</p>
    <pre><code>feather --headless --remote-debugging-port 9222
curl http://127.0.0.1:9222/json/version</code></pre>
    <h2 id="sec-3">2. Network Interception &amp; Mocking</h2>
    <p>Use the CDP Fetch domain to intercept requests before they hit the network, inject synthetic JSON responses, or simulate offline failures deterministically.</p>
    <pre><code>await cdp.send('Fetch.enable', { patterns: [{ urlPattern: '*/api/*' }] });
await cdp.send('Fetch.fulfillRequest', {
  requestId,
  responseCode: 200,
  body: Buffer.from('{"ok":true}').toString('base64')
});</code></pre>
    <h2 id="sec-5">3. Vector &amp; Paginated PDF Export</h2>
    <p>Generate standards-compliant PDF 1.4 documents with configurable landscape orientation, margins, page ranges, and background graphics.</p>
    <p>See also: <a href="/archetype/spa_dashboard">Live Telemetry Dashboard</a> and <a href="/archetype/large_data_table">Financial Ledger</a>.</p>
  </main>
</body>
</html>`;
}

function buildArchetypeNewsEditorial() {
  const articles = [
    ['Systems', 'Memory-Tuned Native Browser Hosts Cut RAM Without Sacrificing Web Compat', 'Engineering teams running parallel LLM workflows and daily browsing report steep reductions in memory pressure.'],
    ['AI Agents', 'Structured Snapshots Replace Fragile Pixel-Only Web Automation', 'Semantic DOM outlines paired with targeted screenshots reduce token spend across multi-step tasks.'],
    ['Privacy', 'Built-In 4,805-Host Ad & Tracker Blocking Cuts Network Overhead', 'Blocking tracking pixels and ad scripts before execution speeds up page loads and lowers heap usage.'],
    ['Protocols', 'CDP v1.5 Brings Full Fetch Interception and Emulation Support', 'Developers can mock APIs, emulate dark mode, and override timezones across desktop and headless sessions.'],
    ['Benchmarks', 'Measuring Marginal RAM per Tab Across 25 Concurrent Workloads', 'Full OS process-tree accounting reveals hidden helper process overhead in multi-process browsers.'],
    ['Standards', '100% HTML5, Shadow DOM, WebSocket, and CSS Grid Compatibility', 'Full standards compliance ensures enterprise dashboards, SPAs, and modern web apps work out of the box.'],
    ['Cloud', 'High-Density Browser Fleets on Compact Edge Instances', 'A 1 MB native launcher and aggressive tab hibernation unlock higher concurrency per gigabyte of RAM.'],
    ['Tooling', 'Zero-Dependency Verification Suites Eliminate CI Flake', 'Self-hosted loopback fixtures keep regression tests deterministic across Windows, Linux, and macOS.'],
    ['Open Source', 'Cross-Platform MCP Servers Standardize Browser Control', 'Thirty-seven typed tools let coding agents inspect console logs, network bodies, and PDFs.'],
  ];
  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>The Daily Systems Chronicle</title>
  <style>
    * { box-sizing: border-box; }
    body { margin: 0; font-family: Georgia, serif; background: #fafaf9; color: #1c1917; }
    header { background: #1c1917; color: #fafaf9; padding: 16px 28px; display: flex; justify-content: space-between; align-items: center; }
    header nav a { color: #e7e5e4; text-decoration: none; margin-left: 16px; font-family: sans-serif; font-size: 13px; }
    .wrap { max-width: 1020px; margin: 0 auto; padding: 20px; }
    .hero { display: grid; grid-template-columns: 2fr 1fr; gap: 20px; background: #fff; border: 1px solid #d6d3d1; padding: 20px; margin-bottom: 20px; }
    .grid { display: grid; grid-template-columns: repeat(3, 1fr); gap: 16px; }
    article { background: #fff; border: 1px solid #e7e5e4; padding: 14px; }
    .kicker { font-family: sans-serif; font-size: 11px; text-transform: uppercase; color: #0f766e; font-weight: bold; }
    h2 { font-size: 17px; margin: 6px 0; }
    p { font-size: 13px; line-height: 1.45; color: #44403c; }
  </style>
</head>
<body>
  <header>
    <div><strong style="font-size:22px;">The Daily Systems Chronicle</strong></div>
    <nav>
      <a href="#top">Front Page</a>
      <a href="#systems">Systems</a>
      <a href="#ai">AI Agents</a>
      <a href="#privacy">Privacy</a>
      <a href="#benchmarks">Benchmarks</a>
    </nav>
  </header>
  <div class="wrap">
    <section class="hero" id="top">
      <div>
        <span class="kicker">Special Report</span>
        <h1 style="margin:6px 0 10px 0;">Inside the Next Generation of Low-RAM Desktop &amp; Agent Browsers</h1>
        <p>As autonomous software agents scale from single-tab scripts to persistent multi-tab fleets, browser architecture is unifying around minimal native shells, aggressive tab hibernation, and 100% web compatibility.</p>
        <a href="/archetype/tech_docs">Read full technical dossier</a>
      </div>
      <div style="display:flex;flex-direction:column;align-items:center;justify-content:center;background:#0f172a;padding:12px;border-radius:6px;">
        <img src="/logo.png" width="64" height="64" alt="Edition emblem">
        <svg width="160" height="44" viewBox="0 0 160 44" xmlns="http://www.w3.org/2000/svg" style="margin-top:8px;">
          <rect x="0" y="18" width="44" height="24" fill="#2dd4bf" />
          <rect x="54" y="8" width="44" height="34" fill="#38bdf8" />
          <rect x="108" y="2" width="44" height="40" fill="#fbbf24" />
        </svg>
      </div>
    </section>
    <section class="grid" id="systems">
      ${articles.map(([cat, title, summary], i) => `
      <article>
        <span class="kicker">${cat}</span>
        <h2><a href="#story-${i}" style="color:inherit;text-decoration:none;">${title}</a></h2>
        <p>${summary}</p>
      </article>`).join('')}
    </section>
  </div>
</body>
</html>`;
}

function buildArchetypeEcommerce() {
  const categories = ['Compute', 'Storage', 'Networking', 'Sensors'];
  const products = Array.from({ length: 24 }, (_, i) => {
    const cat = categories[i % categories.length];
    const price = (29.99 + i * 14.5).toFixed(2);
    const rating = (4.1 + (i % 9) * 0.1).toFixed(1);
    return {
      id: `PRD-${1000 + i}`,
      name: `${cat} Module Pro ${i + 1}`,
      cat,
      price,
      rating,
    };
  });
  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>Feather Hardware Catalog — 24 Products</title>
  <style>
    * { box-sizing: border-box; }
    body { margin: 0; font-family: system-ui, sans-serif; background: #f8fafc; color: #0f172a; }
    header { background: #1e293b; color: #fff; padding: 14px 24px; display: flex; justify-content: space-between; align-items: center; }
    .toolbar { padding: 14px 24px; background: #e2e8f0; display: flex; gap: 10px; align-items: center; flex-wrap: wrap; }
    .grid { padding: 20px 24px; display: grid; grid-template-columns: repeat(4, 1fr); gap: 14px; }
    .product { background: #fff; border: 1px solid #cbd5e1; border-radius: 6px; padding: 12px; display: flex; flex-direction: column; justify-content: space-between; }
    .price { font-size: 16px; font-weight: bold; color: #0f766e; }
    .rating { font-size: 12px; color: #b45309; }
    button { background: #0f766e; color: #fff; border: none; padding: 6px 10px; border-radius: 4px; cursor: pointer; }
  </style>
</head>
<body>
  <header>
    <h1 style="margin:0;font-size:19px;">Feather Hardware Store</h1>
    <div>Cart: <strong id="cart-count">0</strong> items</div>
  </header>
  <div class="toolbar">
    <label for="cat-filter">Category:</label>
    <select id="cat-filter">
      <option value="all">All Categories (24)</option>
      ${categories.map((c) => `<option value="${c}">${c}</option>`).join('')}
    </select>
    <a href="/archetype/tech_docs">Spec Sheets</a>
    <a href="/archetype/large_data_table">Bulk Pricing</a>
  </div>
  <main class="grid" id="product-grid">
    ${products.map((p) => `
    <article class="product" data-cat="${p.cat}">
      <div>
        <small style="color:#64748b;">${p.id} · ${p.cat}</small>
        <h3 style="margin:4px 0 6px 0;font-size:14px;"><a href="#${p.id}" style="color:#0f172a;text-decoration:none;">${p.name}</a></h3>
        <div class="rating">Rating: ${p.rating} / 5.0</div>
      </div>
      <div style="margin-top:10px;display:flex;justify-content:space-between;align-items:center;">
        <span class="price">$${p.price}</span>
        <button type="button" class="add-btn" data-id="${p.id}">Add to Cart</button>
      </div>
    </article>`).join('')}
  </main>
  <script>
    var cart = 0;
    document.getElementById('product-grid').addEventListener('click', function(e) {
      if (e.target && e.target.classList && e.target.classList.contains('add-btn')) {
        cart++;
        document.getElementById('cart-count').textContent = String(cart);
      }
    });
    document.getElementById('cat-filter').addEventListener('change', function(e) {
      var val = e.target.value;
      var cards = document.querySelectorAll('.product');
      for (var i = 0; i < cards.length; i++) {
        cards[i].style.display = (val === 'all' || cards[i].getAttribute('data-cat') === val) ? '' : 'none';
      }
    });
  </script>
</body>
</html>`;
}

function buildArchetypeSpaDashboard() {
  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>Fleet Telemetry SPA Dashboard</title>
  <style>
    * { box-sizing: border-box; }
    body { margin: 0; font-family: system-ui, sans-serif; background: #0f172a; color: #f1f5f9; padding: 20px; }
    .kpis { display: grid; grid-template-columns: repeat(4, 1fr); gap: 14px; margin: 16px 0; }
    .kpi { background: #1e293b; border: 1px solid #334155; border-radius: 8px; padding: 14px; }
    .kpi-val { font-size: 24px; font-weight: bold; color: #2dd4bf; margin-top: 4px; }
    table { width: 100%; border-collapse: collapse; background: #1e293b; border-radius: 8px; overflow: hidden; }
    th, td { padding: 9px 12px; border-bottom: 1px solid #334155; text-align: left; font-size: 13px; }
    th { background: #0b1120; color: #94a3b8; }
    a { color: #38bdf8; }
  </style>
</head>
<body>
  <header style="display:flex;justify-content:space-between;align-items:center;">
    <h1 style="margin:0;font-size:20px;">Feather Fleet Telemetry</h1>
    <nav style="display:flex;gap:14px;">
      <a href="/archetype/tech_docs">Docs</a>
      <a href="/archetype/large_data_table">Raw Ledger</a>
    </nav>
  </header>
  <section class="kpis" id="kpi-container">
    <div class="kpi"><div>Loading metrics...</div></div>
  </section>
  <section>
    <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:8px;">
      <h2 style="margin:0;font-size:16px;">Active Worker Services</h2>
      <button id="sort-latency" type="button" style="background:#0d9488;color:#fff;border:none;padding:6px 12px;border-radius:4px;">Sort by Latency</button>
    </div>
    <table>
      <thead><tr><th>Service</th><th>Region</th><th>RPS</th><th>P95 Latency (ms)</th><th>RAM (MB)</th><th>Status</th></tr></thead>
      <tbody id="metrics-tbody"><tr><td colspan="6">Fetching /api/metrics...</td></tr></tbody>
    </table>
  </section>
  <script>
    window.__spaHydrated = false;
    var currentRows = [];
    function renderRows(rows) {
      var tbody = document.getElementById('metrics-tbody');
      tbody.innerHTML = rows.map(function(r) {
        return '<tr><td><a href="#svc-' + r.id + '">' + r.service + '</a></td><td>' + r.region + '</td><td>' + r.rps + '</td><td>' + r.p95_ms + '</td><td>' + r.ram_mb + '</td><td>' + r.status + '</td></tr>';
      }).join('');
    }
    document.getElementById('sort-latency').addEventListener('click', function() {
      currentRows.sort(function(a, b) { return a.p95_ms - b.p95_ms; });
      renderRows(currentRows);
    });
    fetch('/api/metrics')
      .then(function(r) { return r.json(); })
      .then(function(data) {
        document.getElementById('kpi-container').innerHTML = data.kpis.map(function(k) {
          return '<div class="kpi"><div style="color:#94a3b8;font-size:12px;">' + k.label + '</div><div class="kpi-val">' + k.value + '</div></div>';
        }).join('');
        currentRows = data.services.slice();
        renderRows(currentRows);
        window.__spaHydrated = true;
      });
  </script>
</body>
</html>`;
}

function buildArchetypeLargeTable() {
  const regions = ['NA-East', 'NA-West', 'EU-Central', 'AP-Tokyo'];
  let totalRev = 0;
  let totalCost = 0;
  const rows = [];
  for (let i = 1; i <= 500; i++) {
    const rev = 10000 + ((i * 7919) % 45000);
    const cost = Math.round(rev * (0.45 + ((i % 7) * 0.04)));
    const margin = rev - cost;
    totalRev += rev;
    totalCost += cost;
    rows.push(
      `<tr><td>ACC-${String(i).padStart(4, '0')}</td><td>${regions[i % regions.length]}</td><td>Q${(i % 4) + 1} 2026</td><td>$${rev.toLocaleString('en-US')}</td><td>$${cost.toLocaleString('en-US')}</td><td>$${margin.toLocaleString('en-US')}</td></tr>`,
    );
  }
  const totalMargin = totalRev - totalCost;
  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>Financial Ledger — 500 Accounts</title>
  <style>
    body { margin: 0; padding: 18px; font-family: system-ui, sans-serif; background: #ffffff; color: #0f172a; }
    header { display: flex; justify-content: space-between; align-items: center; margin-bottom: 14px; border-bottom: 2px solid #0f172a; padding-bottom: 10px; }
    table { width: 100%; border-collapse: collapse; font-size: 12px; }
    th, td { border: 1px solid #cbd5e1; padding: 5px 8px; text-align: right; }
    th:first-child, td:first-child, th:nth-child(2), td:nth-child(2) { text-align: left; }
    th { background: #1e293b; color: #f8fafc; }
    tfoot td { background: #f1f5f9; font-weight: bold; }
  </style>
</head>
<body>
  <header>
    <h1 style="margin:0;font-size:19px;">Quarterly Consolidated Financial Ledger (500 Accounts)</h1>
    <nav style="display:flex;gap:12px;"><a href="/archetype/spa_dashboard">Dashboard</a><a href="/archetype/tech_docs">Methodology</a></nav>
  </header>
  <table>
    <thead>
      <tr><th>Account</th><th>Region</th><th>Quarter</th><th>Revenue</th><th>Cost</th><th>Net Margin</th></tr>
    </thead>
    <tbody>
      ${rows.join('\n')}
    </tbody>
    <tfoot>
      <tr><td colspan="3">Grand Totals (500 rows)</td><td>$${totalRev.toLocaleString('en-US')}</td><td>$${totalCost.toLocaleString('en-US')}</td><td>$${totalMargin.toLocaleString('en-US')}</td></tr>
    </tfoot>
  </table>
</body>
</html>`;
}

function buildMetricsJson() {
  const regions = ['us-east', 'us-west', 'eu-west', 'ap-south'];
  const services = Array.from({ length: 16 }, (_, i) => ({
    id: i + 1,
    service: `agent-worker-${String(i + 1).padStart(2, '0')}`,
    region: regions[i % regions.length],
    rps: 120 + i * 27,
    p95_ms: 14 + ((i * 7) % 35),
    ram_mb: 28 + (i % 9) * 3,
    status: i % 11 === 0 ? 'degraded' : 'healthy',
  }));
  return JSON.stringify({
    kpis: [
      { label: 'Active Tabs', value: '1,240' },
      { label: 'Median Latency', value: '21.4 ms' },
      { label: 'Web Compat', value: '100%' },
      { label: 'Success Rate', value: '99.94%' },
    ],
    services,
  });
}

// --- RFC 6455 Raw WebSocket Frame Helpers ---

function encodeWsTextFrame(text) {
  const payload = Buffer.from(text, 'utf8');
  const len = payload.length;
  let header;
  if (len < 126) {
    header = Buffer.from([0x81, len]);
  } else if (len < 65536) {
    header = Buffer.alloc(4);
    header[0] = 0x81;
    header[1] = 126;
    header.writeUInt16BE(len, 2);
  } else {
    header = Buffer.alloc(10);
    header[0] = 0x81;
    header[1] = 127;
    header.writeBigUInt64BE(BigInt(len), 2);
  }
  return Buffer.concat([header, payload]);
}

function attachWsEchoHandler(httpServer) {
  const WS_GUID = '258EAFA5-E914-47DA-95CA-C5AB0DC85B11';
  httpServer.on('upgrade', (req, socket) => {
    const urlPath = (req.url ?? '/').split('?')[0];
    if (urlPath !== '/ws') {
      socket.write('HTTP/1.1 404 Not Found\r\n\r\n');
      socket.destroy();
      return;
    }
    const key = req.headers['sec-websocket-key'];
    if (!key) {
      socket.write('HTTP/1.1 400 Bad Request\r\n\r\n');
      socket.destroy();
      return;
    }
    const accept = createHash('sha1').update(String(key) + WS_GUID).digest('base64');
    socket.write(
      'HTTP/1.1 101 Switching Protocols\r\n' +
      'Upgrade: websocket\r\n' +
      'Connection: Upgrade\r\n' +
      `Sec-WebSocket-Accept: ${accept}\r\n\r\n`,
    );

    let buf = Buffer.alloc(0);
    socket.on('data', (chunk) => {
      buf = Buffer.concat([buf, chunk]);
      while (buf.length >= 2) {
        const b0 = buf[0];
        const b1 = buf[1];
        const opcode = b0 & 0x0f;
        const masked = (b1 & 0x80) !== 0;
        let payloadLen = b1 & 0x7f;
        let offset = 2;
        if (payloadLen === 126) {
          if (buf.length < 4) return;
          payloadLen = buf.readUInt16BE(2);
          offset = 4;
        } else if (payloadLen === 127) {
          if (buf.length < 10) return;
          payloadLen = Number(buf.readBigUInt64BE(2));
          offset = 10;
        }
        const maskLen = masked ? 4 : 0;
        if (buf.length < offset + maskLen + payloadLen) return;

        const maskKey = masked ? buf.subarray(offset, offset + 4) : null;
        offset += maskLen;
        const payload = Buffer.from(buf.subarray(offset, offset + payloadLen));
        buf = buf.subarray(offset + payloadLen);

        if (masked && maskKey) {
          for (let i = 0; i < payload.length; i++) payload[i] ^= maskKey[i & 3];
        }

        if (opcode === 0x8) {
          try { socket.write(Buffer.from([0x88, 0x00])); } catch {}
          socket.end();
          return;
        } else if (opcode === 0x9) {
          try { socket.write(Buffer.concat([Buffer.from([0x8a, payload.length]), payload])); } catch {}
        } else if (opcode === 0x1) {
          const text = payload.toString('utf8');
          try { socket.write(encodeWsTextFrame(`echo:${text}`)); } catch {}
        }
      }
    });
    socket.on('error', () => {});
  });
}

async function startFixtureServer() {
  const logoPng = createDeterministicPng(64, 64);
  const capabilityHtml = buildCapabilityPageHtml();
  const iframeChildHtml = buildIframeChildHtml();
  const workflowHtml = buildAgentWorkflowHtml();
  const metricsJson = buildMetricsJson();
  const archetypes = {
    tech_docs: buildArchetypeTechDocs(),
    news_editorial: buildArchetypeNewsEditorial(),
    ecommerce_catalog: buildArchetypeEcommerce(),
    spa_dashboard: buildArchetypeSpaDashboard(),
    large_data_table: buildArchetypeLargeTable(),
  };
  const tabPages = new Map();
  const getTabPage = (idx) => {
    if (!tabPages.has(idx)) tabPages.set(idx, buildBenchTabHtml(idx));
    return tabPages.get(idx);
  };

  const server = createServer((req, res) => {
    const rawUrl = req.url ?? '/';
    const urlPath = rawUrl.split('?')[0];

    const corsHeaders = {
      'Access-Control-Allow-Origin': '*',
      'Access-Control-Allow-Methods': 'GET, POST, OPTIONS',
      'Access-Control-Allow-Headers': 'Content-Type, X-Bench-Suite, Authorization',
      'Cache-Control': 'no-store',
    };

    if (req.method === 'OPTIONS') {
      res.writeHead(204, corsHeaders);
      res.end();
      return;
    }

    if (urlPath === '/' || urlPath === '/capability') {
      res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
      res.end(capabilityHtml);
      return;
    }
    if (urlPath === '/next') {
      res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
      res.end('<!doctype html><html><head><title>Next Page</title></head><body><h1>Next Page Loaded</h1></body></html>');
      return;
    }
    if (urlPath === '/iframe-child') {
      res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
      res.end(iframeChildHtml);
      return;
    }
    if (urlPath === '/cookie-set') {
      res.writeHead(200, {
        'Content-Type': 'text/html; charset=utf-8',
        'Set-Cookie': 'bench_http=http_val_42; Path=/',
        'Cache-Control': 'no-store',
      });
      res.end('<!doctype html><html><head><title>Cookie Set</title></head><body><p>Cookie set via HTTP</p></body></html>');
      return;
    }
    if (urlPath === '/agent-workflow') {
      res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
      res.end(workflowHtml);
      return;
    }
    if (urlPath === '/logo.png') {
      res.writeHead(200, { 'Content-Type': 'image/png', 'Cache-Control': 'no-store' });
      res.end(logoPng);
      return;
    }
    if (urlPath === '/api/data') {
      res.writeHead(200, { 'Content-Type': 'application/json; charset=utf-8', ...corsHeaders });
      res.end(JSON.stringify({ ok: true, service: 'feather-bench', items: [10, 20, 30], token: 'alpha-9' }));
      return;
    }
    if (urlPath === '/api/workflow-data') {
      res.writeHead(200, { 'Content-Type': 'application/json; charset=utf-8', ...corsHeaders });
      res.end(JSON.stringify({ ok: true, source: 'origin', items: [{ id: 1, sku: 'SKU-101' }, { id: 2, sku: 'SKU-102' }] }));
      return;
    }
    if (urlPath === '/api/metrics') {
      res.writeHead(200, { 'Content-Type': 'application/json; charset=utf-8', ...corsHeaders });
      res.end(metricsJson);
      return;
    }
    if (urlPath === '/api/headers') {
      res.writeHead(200, { 'Content-Type': 'application/json; charset=utf-8', ...corsHeaders });
      res.end(JSON.stringify(req.headers));
      return;
    }
    if (urlPath === '/api/echo') {
      let body = '';
      req.on('data', (c) => { body += c.toString('utf8'); });
      req.on('end', () => {
        let parsed = null;
        try { parsed = JSON.parse(body); } catch { parsed = body; }
        res.writeHead(200, { 'Content-Type': 'application/json; charset=utf-8', ...corsHeaders });
        res.end(JSON.stringify({ method: req.method, received: parsed, headers: req.headers }));
      });
      return;
    }

    const tabMatch = /^\/tab\/(\d+)$/.exec(urlPath);
    if (tabMatch) {
      const idx = Number(tabMatch[1]);
      res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
      res.end(getTabPage(idx));
      return;
    }

    const archMatch = /^\/archetype\/([a-z0-9_]+)$/.exec(urlPath);
    if (archMatch && archetypes[archMatch[1]]) {
      res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
      res.end(archetypes[archMatch[1]]);
      return;
    }

    res.writeHead(404, { 'Content-Type': 'text/plain; charset=utf-8' });
    res.end('Not found');
  });

  attachWsEchoHandler(server);
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const { port } = server.address();
  return {
    port,
    baseUrl: `http://127.0.0.1:${port}`,
    wsUrl: `ws://127.0.0.1:${port}/ws`,
    close: () =>
      new Promise((resolve) => {
        server.closeAllConnections?.();
        server.close(() => resolve());
      }),
  };
}

// ---------------------------------------------------------------------------
// 3. Zero-Dependency CDP WebSocket Client & Strict Page Target Filtering
// ---------------------------------------------------------------------------

/** Internal UI, extension, and DevTools URLs that are never browsable targets. */
const INTERNAL_TARGET_URL_RE = /^(?:chrome-extension|edge-extension|extension|devtools|chrome-devtools|chrome-untrusted|chrome|edge|feather):/i;

function isBrowsablePageTarget(target) {
  if (!target || target.type !== 'page') return false;
  const url = String(target.url ?? '').trim();
  if (url !== '' && INTERNAL_TARGET_URL_RE.test(url)) return false;
  return true;
}

function connectCdp(wsUrl, connectTimeoutMs = 15000) {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(wsUrl);
    const pending = new Map();
    const events = [];
    const listeners = new Set();
    let nextId = 0;
    let settled = false;

    const timer = setTimeout(() => {
      if (!settled) {
        settled = true;
        try { ws.close(); } catch {}
        reject(new Error(`CDP WebSocket connect timeout: ${wsUrl}`));
      }
    }, connectTimeoutMs);

    ws.onerror = (ev) => {
      if (!settled) {
        settled = true;
        clearTimeout(timer);
        reject(new Error(`CDP WebSocket error (${wsUrl}): ${ev?.message ?? 'connection failed'}`));
      }
    };

    ws.onclose = () => {
      for (const [, w] of pending) {
        clearTimeout(w.timer);
        w.reject(new Error('CDP WebSocket closed before response'));
      }
      pending.clear();
    };

    ws.onmessage = (msg) => {
      let data;
      try {
        data = JSON.parse(typeof msg.data === 'string' ? msg.data : String(msg.data));
      } catch {
        return;
      }
      if (typeof data.id === 'number') {
        const w = pending.get(data.id);
        if (w) {
          pending.delete(data.id);
          clearTimeout(w.timer);
          if (data.error) {
            const err = new Error(`CDP error (${data.error.code ?? ''}): ${data.error.message}`);
            err.cdpError = data.error;
            w.reject(err);
          } else {
            w.resolve(data.result ?? {});
          }
        }
        return;
      }
      events.push(data);
      for (const fn of [...listeners]) {
        try { fn(data); } catch {}
      }
    };

    ws.onopen = () => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve({
        events,
        close() {
          try { ws.close(); } catch {}
        },
        onEvent(fn) {
          listeners.add(fn);
          return () => listeners.delete(fn);
        },
        send(method, params = {}, sessionId = undefined, timeoutMs = 20000) {
          const id = ++nextId;
          const payload = { id, method, params };
          if (sessionId) payload.sessionId = sessionId;
          return new Promise((res, rej) => {
            const t = setTimeout(() => {
              pending.delete(id);
              rej(new Error(`CDP timeout (${timeoutMs}ms) on ${method}`));
            }, timeoutMs);
            pending.set(id, { resolve: res, reject: rej, timer: t });
            ws.send(JSON.stringify(payload));
          });
        },
        waitForEvent(method, { since = 0, sessionId = undefined, predicate = null, timeoutMs = 15000 } = {}) {
          const matches = (ev) =>
            ev.method === method &&
            (sessionId === undefined || ev.sessionId === sessionId) &&
            (!predicate || predicate(ev));

          for (let i = since; i < events.length; i++) {
            if (matches(events[i])) return Promise.resolve(events[i]);
          }
          return new Promise((res, rej) => {
            const onEv = (ev) => {
              if (matches(ev)) {
                clearTimeout(t);
                listeners.delete(onEv);
                res(ev);
              }
            };
            const t = setTimeout(() => {
              listeners.delete(onEv);
              rej(new Error(`Timed out waiting for CDP event ${method}`));
            }, timeoutMs);
            listeners.add(onEv);
          });
        },
        async evaluate(expression, sessionId = undefined, timeoutMs = 20000) {
          const reply = await this.send(
            'Runtime.evaluate',
            { expression, returnByValue: true, awaitPromise: true },
            sessionId,
            timeoutMs,
          );
          if (reply.exceptionDetails) {
            throw new Error(
              reply.exceptionDetails.exception?.description ??
              reply.exceptionDetails.text ??
              'Runtime.evaluate exception',
            );
          }
          return reply.result?.value;
        },
      });
    };
  });
}

// ---------------------------------------------------------------------------
// 4. Cross-Platform Process-Tree Memory Sampler (Windows / Linux / macOS)
// ---------------------------------------------------------------------------

const WIN32_MEM_SAMPLER_PS = `
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;

public static class BenchMemTree {
    [StructLayout(LayoutKind.Sequential)]
    struct PROCESS_MEMORY_COUNTERS_EX2 {
        public uint cb;
        public uint PageFaultCount;
        public UIntPtr PeakWorkingSetSize;
        public UIntPtr WorkingSetSize;
        public UIntPtr QuotaPeakPagedPoolUsage;
        public UIntPtr QuotaPagedPoolUsage;
        public UIntPtr QuotaPeakNonPagedPoolUsage;
        public UIntPtr QuotaNonPagedPoolUsage;
        public UIntPtr PagefileUsage;
        public UIntPtr PeakPagefileUsage;
        public UIntPtr PrivateUsage;
        public UIntPtr PrivateWorkingSetSize;
        public ulong SharedCommitUsage;
    }

    [StructLayout(LayoutKind.Sequential)]
    struct PROCESS_MEMORY_COUNTERS_EX {
        public uint cb;
        public uint PageFaultCount;
        public UIntPtr PeakWorkingSetSize;
        public UIntPtr WorkingSetSize;
        public UIntPtr QuotaPeakPagedPoolUsage;
        public UIntPtr QuotaPagedPoolUsage;
        public UIntPtr QuotaPeakNonPagedPoolUsage;
        public UIntPtr QuotaNonPagedPoolUsage;
        public UIntPtr PagefileUsage;
        public UIntPtr PeakPagefileUsage;
        public UIntPtr PrivateUsage;
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct PROCESSENTRY32W {
        public uint dwSize;
        public uint cntUsage;
        public uint th32ProcessID;
        public IntPtr th32DefaultHeapID;
        public uint th32ModuleID;
        public uint cntThreads;
        public uint th32ParentProcessID;
        public int pcPriClassBase;
        public uint dwFlags;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)]
        public string szExeFile;
    }

    [DllImport("kernel32.dll", SetLastError = true)]
    static extern IntPtr CreateToolhelp32Snapshot(uint dwFlags, uint th32ProcessID);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern bool Process32FirstW(IntPtr hSnapshot, ref PROCESSENTRY32W lppe);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern bool Process32NextW(IntPtr hSnapshot, ref PROCESSENTRY32W lppe);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern IntPtr OpenProcess(uint dwDesiredAccess, bool bInheritHandle, uint dwProcessId);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool CloseHandle(IntPtr hObject);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool GetProcessTimes(IntPtr hProcess, out long created, out long exited, out long kernel, out long user);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool GetExitCodeProcess(IntPtr hProcess, out uint lpExitCode);
    [DllImport("psapi.dll", SetLastError = true, EntryPoint = "GetProcessMemoryInfo")]
    static extern bool GetProcessMemoryInfoEx2(IntPtr hProcess, out PROCESS_MEMORY_COUNTERS_EX2 ppsmemCounters, uint cb);
    [DllImport("psapi.dll", SetLastError = true, EntryPoint = "GetProcessMemoryInfo")]
    static extern bool GetProcessMemoryInfoEx(IntPtr hProcess, out PROCESS_MEMORY_COUNTERS_EX ppsmemCounters, uint cb);

    public class ProcRow {
        public uint pid;
        public string name;
        public ulong privateWorkingSet;
        public ulong privateCommit;
        public ulong workingSet;
    }

    public static List<ProcRow> Measure(uint[] roots) {
        var result = new List<ProcRow>();
        IntPtr snap = CreateToolhelp32Snapshot(2, 0);
        if (snap == new IntPtr(-1)) return result;
        var children = new Dictionary<uint, List<uint>>();
        var names = new Dictionary<uint, string>();
        try {
            var pe = new PROCESSENTRY32W();
            pe.dwSize = (uint)Marshal.SizeOf(typeof(PROCESSENTRY32W));
            if (Process32FirstW(snap, ref pe)) {
                do {
                    names[pe.th32ProcessID] = pe.szExeFile;
                    List<uint> list;
                    if (!children.TryGetValue(pe.th32ParentProcessID, out list)) {
                        list = new List<uint>();
                        children[pe.th32ParentProcessID] = list;
                    }
                    list.Add(pe.th32ProcessID);
                } while (Process32NextW(snap, ref pe));
            }
        } finally {
            CloseHandle(snap);
        }

        var seen = new HashSet<uint>();
        var stack = new Stack<Tuple<uint, long>>();
        foreach (var r in roots) {
            if (r != 0 && seen.Add(r)) stack.Push(Tuple.Create(r, 0L));
        }

        while (stack.Count > 0) {
            var item = stack.Pop();
            uint pid = item.Item1;
            long parentCreated = item.Item2;
            IntPtr h = OpenProcess(0x1000, false, pid);
            if (h == IntPtr.Zero) continue;
            try {
                long created, exited, kernel, user;
                if (!GetProcessTimes(h, out created, out exited, out kernel, out user)) created = 0;
                if (parentCreated != 0 && created != 0 && created < parentCreated) continue;

                uint exitCode = 0;
                bool stillAlive = !GetExitCodeProcess(h, out exitCode) || exitCode == 259;

                if (stillAlive) {
                    string nm;
                    names.TryGetValue(pid, out nm);
                    var pmc2 = new PROCESS_MEMORY_COUNTERS_EX2();
                    pmc2.cb = (uint)Marshal.SizeOf(typeof(PROCESS_MEMORY_COUNTERS_EX2));
                    if (GetProcessMemoryInfoEx2(h, out pmc2, pmc2.cb)) {
                        result.Add(new ProcRow {
                            pid = pid,
                            name = nm ?? "",
                            privateWorkingSet = pmc2.PrivateWorkingSetSize.ToUInt64(),
                            privateCommit = pmc2.PrivateUsage.ToUInt64(),
                            workingSet = pmc2.WorkingSetSize.ToUInt64()
                        });
                    } else {
                        var pmc1 = new PROCESS_MEMORY_COUNTERS_EX();
                        pmc1.cb = (uint)Marshal.SizeOf(typeof(PROCESS_MEMORY_COUNTERS_EX));
                        if (GetProcessMemoryInfoEx(h, out pmc1, pmc1.cb)) {
                            result.Add(new ProcRow {
                                pid = pid,
                                name = nm ?? "",
                                privateWorkingSet = pmc1.WorkingSetSize.ToUInt64(),
                                privateCommit = pmc1.PrivateUsage.ToUInt64(),
                                workingSet = pmc1.WorkingSetSize.ToUInt64()
                            });
                        }
                    }
                }

                List<uint> kids;
                if (children.TryGetValue(pid, out kids)) {
                    foreach (var c in kids) {
                        if (seen.Add(c)) stack.Push(Tuple.Create(c, created));
                    }
                }
            } finally {
                CloseHandle(h);
            }
        }
        return result;
    }
}
'@
[Console]::Out.WriteLine("READY")
[Console]::Out.Flush()
while ($true) {
    $line = [Console]::In.ReadLine()
    if ($null -eq $line -or $line -eq "QUIT") { break }
    $pids = @()
    foreach ($tok in $line.Split(',')) {
        $t = $tok.Trim()
        if ($t.Length -gt 0) { $pids += [uint32]$t }
    }
    $rows = [BenchMemTree]::Measure([uint32[]]$pids)
    $pws = [uint64]0; $pc = [uint64]0; $ws = [uint64]0
    foreach ($r in $rows) { $pws += $r.privateWorkingSet; $pc += $r.privateCommit; $ws += $r.workingSet }
    $out = @{
        processes = $rows.Count
        privateBytes = $pws
        privateCommitBytes = $pc
        rssBytes = $ws
        pids = @($rows | ForEach-Object { $_.pid })
    }
    [Console]::Out.WriteLine(($out | ConvertTo-Json -Compress -Depth 3))
    [Console]::Out.Flush()
}
`;

class ProcessTreeSampler {
  constructor(winProc = null) {
    this.winProc = winProc;
    this.buffer = '';
    this.waiters = [];
    if (winProc) {
      winProc.stdout.on('data', (chunk) => {
        this.buffer += chunk.toString('utf8');
        while (true) {
          const nl = this.buffer.indexOf('\n');
          if (nl < 0) break;
          const line = this.buffer.slice(0, nl).replace(/\r$/, '');
          this.buffer = this.buffer.slice(nl + 1);
          const w = this.waiters.shift();
          if (w) w.resolve(line);
        }
      });
      winProc.on('exit', (code) => {
        while (this.waiters.length) {
          this.waiters.shift().reject(new Error(`Win32 sampler exited (code=${code})`));
        }
      });
    }
  }

  static async create() {
    if (process.platform !== 'win32') return new ProcessTreeSampler(null);
    const encoded = Buffer.from(WIN32_MEM_SAMPLER_PS, 'utf16le').toString('base64');
    const proc = spawn('powershell.exe', ['-NoProfile', '-NonInteractive', '-EncodedCommand', encoded], {
      stdio: ['pipe', 'pipe', 'pipe'],
      windowsHide: true,
    });
    let stderr = '';
    proc.stderr.on('data', (d) => { stderr += d.toString('utf8'); });
    const sampler = new ProcessTreeSampler(proc);
    const ready = await sampler._readLine(20000).catch((err) => {
      killProcessTree(proc.pid);
      throw new Error(`Win32 memory sampler failed: ${err.message}\n${stderr}`);
    });
    if (ready !== 'READY') {
      killProcessTree(proc.pid);
      throw new Error(`Unexpected Win32 sampler handshake: ${ready}`);
    }
    return sampler;
  }

  _readLine(timeoutMs = 10000) {
    return new Promise((resolve, reject) => {
      const t = setTimeout(() => {
        const idx = this.waiters.findIndex((w) => w.resolve === wrappedResolve);
        if (idx >= 0) this.waiters.splice(idx, 1);
        reject(new Error('Win32 sampler timeout'));
      }, timeoutMs);
      const wrappedResolve = (v) => { clearTimeout(t); resolve(v); };
      const wrappedReject = (e) => { clearTimeout(t); reject(e); };
      this.waiters.push({ resolve: wrappedResolve, reject: wrappedReject });
    });
  }

  async measure(rootPids) {
    const clean = [...new Set(rootPids.filter((p) => Number.isInteger(p) && p > 0))];
    if (clean.length === 0) {
      return { processes: 0, private_mb: 0, rss_mb: 0, private_commit_mb: 0, pids: [] };
    }
    if (process.platform === 'win32') {
      const p = this._readLine(10000);
      this.winProc.stdin.write(clean.join(',') + '\n');
      const parsed = JSON.parse(await p);
      return {
        processes: parsed.processes,
        private_mb: toMB(parsed.privateBytes),
        rss_mb: toMB(parsed.rssBytes),
        private_commit_mb: toMB(parsed.privateCommitBytes),
        pids: Array.isArray(parsed.pids) ? parsed.pids : [],
      };
    }
    if (process.platform === 'linux') {
      return measureLinuxTree(clean);
    }
    return measureMacTree(clean);
  }

  close() {
    if (this.winProc) {
      try { this.winProc.stdin.write('QUIT\n'); } catch {}
      try { this.winProc.stdin.end(); } catch {}
      if (this.winProc.pid && this.winProc.exitCode === null) {
        killProcessTree(this.winProc.pid);
      }
    }
  }
}

function measureLinuxTree(rootPids) {
  const seen = new Set();
  const stack = [...rootPids];
  const ppidKids = new Map();
  try {
    for (const ent of fs.readdirSync('/proc')) {
      if (!/^\d+$/.test(ent)) continue;
      const pid = Number(ent);
      try {
        const stat = fs.readFileSync(`/proc/${pid}/stat`, 'utf8');
        const rp = stat.lastIndexOf(')');
        if (rp > 0) {
          const rest = stat.slice(rp + 2).split(' ');
          const ppid = Number(rest[1]);
          if (Number.isInteger(ppid)) {
            if (!ppidKids.has(ppid)) ppidKids.set(ppid, []);
            ppidKids.get(ppid).push(pid);
          }
        }
      } catch {}
    }
  } catch {}

  while (stack.length) {
    const pid = stack.pop();
    if (seen.has(pid)) continue;
    if (!fs.existsSync(`/proc/${pid}`)) continue;
    seen.add(pid);
    try {
      for (const tid of fs.readdirSync(`/proc/${pid}/task`)) {
        try {
          const kids = fs.readFileSync(`/proc/${pid}/task/${tid}/children`, 'utf8').trim();
          if (kids) {
            for (const tok of kids.split(/\s+/)) {
              const k = Number(tok);
              if (Number.isInteger(k) && !seen.has(k)) stack.push(k);
            }
          }
        } catch {}
      }
    } catch {}
    for (const k of ppidKids.get(pid) ?? []) {
      if (!seen.has(k)) stack.push(k);
    }
  }

  let privateKb = 0;
  let rssKb = 0;
  let pssKb = 0;
  const alivePids = [];

  for (const pid of seen) {
    try {
      const rollup = fs.readFileSync(`/proc/${pid}/smaps_rollup`, 'utf8');
      let pDirty = 0;
      let pClean = 0;
      let rss = 0;
      let pss = 0;
      for (const line of rollup.split('\n')) {
        const m = /^(\w+):\s+(\d+)\s+kB/.exec(line);
        if (!m) continue;
        const val = Number(m[2]);
        if (m[1] === 'Private_Dirty') pDirty = val;
        else if (m[1] === 'Private_Clean') pClean = val;
        else if (m[1] === 'Rss') rss = val;
        else if (m[1] === 'Pss') pss = val;
      }
      privateKb += pDirty + pClean || pss || rss;
      rssKb += rss;
      pssKb += pss;
      alivePids.push(pid);
    } catch {
      try {
        const status = fs.readFileSync(`/proc/${pid}/status`, 'utf8');
        const m = /^VmRSS:\s+(\d+)\s+kB/m.exec(status);
        const rss = m ? Number(m[1]) : 0;
        privateKb += rss;
        rssKb += rss;
        alivePids.push(pid);
      } catch {}
    }
  }

  return {
    processes: alivePids.length,
    private_mb: round2(privateKb / 1024),
    rss_mb: round2(rssKb / 1024),
    private_commit_mb: round2((pssKb || privateKb) / 1024),
    pids: alivePids,
  };
}

function measureMacTree(rootPids) {
  const res = spawnSync('ps', ['-eo', 'pid=,ppid=,rss='], { encoding: 'utf8' });
  const kids = new Map();
  const rssMap = new Map();
  for (const line of (res.stdout ?? '').split(/\r?\n/)) {
    const m = /^\s*(\d+)\s+(\d+)\s+(\d+)/.exec(line);
    if (!m) continue;
    const pid = Number(m[1]);
    const ppid = Number(m[2]);
    const rss = Number(m[3]);
    rssMap.set(pid, rss);
    if (!kids.has(ppid)) kids.set(ppid, []);
    kids.get(ppid).push(pid);
  }
  const seen = new Set();
  const stack = [...rootPids];
  while (stack.length) {
    const pid = stack.pop();
    if (seen.has(pid) || !rssMap.has(pid)) continue;
    seen.add(pid);
    for (const k of kids.get(pid) ?? []) stack.push(k);
  }
  let rssKb = 0;
  for (const pid of seen) rssKb += rssMap.get(pid) ?? 0;
  const alivePids = [...seen];
  let privateMb = round2(rssKb / 1024);

  if (alivePids.length > 0) {
    const fp = spawnSync('footprint', ['-p', alivePids.join(','), '--bytes'], { encoding: 'utf8', timeout: 4000 });
    if (fp.status === 0 && fp.stdout) {
      const m = /phys_footprint:\s+(\d+)/i.exec(fp.stdout);
      if (m) privateMb = toMB(Number(m[1]));
    }
  }
  return {
    processes: alivePids.length,
    private_mb: privateMb,
    rss_mb: round2(rssKb / 1024),
    private_commit_mb: privateMb,
    pids: alivePids,
  };
}

function killProcessTree(pid) {
  if (!pid || !Number.isInteger(pid)) return;
  if (process.platform === 'win32') {
    spawnSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore', windowsHide: true });
  } else {
    try { process.kill(-pid, 'SIGKILL'); } catch {}
    try { process.kill(pid, 'SIGKILL'); } catch {}
  }
}

function waitForExit(proc, timeoutMs = 5000) {
  if (proc.exitCode !== null) return Promise.resolve({ exited: true, code: proc.exitCode });
  return new Promise((resolve) => {
    const t = setTimeout(() => resolve({ exited: false, code: null }), timeoutMs);
    proc.once('exit', (code) => {
      clearTimeout(t);
      resolve({ exited: true, code });
    });
  });
}

// ---------------------------------------------------------------------------
// 5. Browser Launchers (Unified Feather Browser v1.5.0 & Google Chrome)
// ---------------------------------------------------------------------------

async function pollCdpVersion(port, timeoutMs = 25000, pollIntervalMs = 20) {
  const baseUrl = `http://127.0.0.1:${port}`;
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const r = await fetch(`${baseUrl}/json/version`);
      if (r.ok) {
        const version = await r.json();
        if (version?.webSocketDebuggerUrl) return { baseUrl, version };
      }
    } catch {}
    await sleep(pollIntervalMs);
  }
  throw new Error(`Timed out waiting for CDP /json/version on port ${port}`);
}

async function launchFeather({ featherBin, initialUrls = [], noSandbox = false, withControlPort = false }) {
  const port = await getFreePort();
  const controlPort = withControlPort ? await getFreePort() : null;
  const dataDir = await fs.promises.mkdtemp(path.join(os.tmpdir(), 'feather-v15-suite-'));
  await fs.promises.writeFile(
    path.join(dataDir, 'config.json'),
    JSON.stringify({
      restore_session: false,
      block_trackers: true,
      suspend_after_secs: 99999,
      discard_after_secs: 0,
      memory_budget_mb: 0,
    }),
  );

  const args = [
    '--headless',
    '--remote-debugging-port', String(port),
    '--remote-allow-origins', '*',
    '--data-dir', dataDir,
  ];
  if (controlPort !== null) {
    args.push('--control-port', String(controlPort));
  }
  if (process.platform !== 'win32' && noSandbox) {
    args.push('--no-sandbox');
  }
  args.push(...initialUrls);

  const tSpawn = performance.now();
  const proc = spawn(featherBin, args, {
    env: { ...process.env, FEATHER_DATA_DIR: dataDir },
    stdio: ['ignore', 'pipe', 'pipe'],
    detached: process.platform !== 'win32',
    windowsHide: true,
  });

  let stdout = '';
  let stderr = '';
  proc.stdout.on('data', (d) => { stdout += d.toString('utf8'); });
  proc.stderr.on('data', (d) => { stderr += d.toString('utf8'); });

  const earlyExit = new Promise((_, reject) => {
    proc.once('exit', (code) => {
      reject(new Error(`Feather exited prematurely (code=${code}). stdout=${stdout.slice(0, 300)} stderr=${stderr.slice(0, 300)}`));
    });
  });

  try {
    const { baseUrl, version } = await Promise.race([
      pollCdpVersion(port, 25000, 15),
      earlyExit,
    ]);
    const cdpReadyMs = performance.now() - tSpawn;
    return {
      kind: 'feather',
      name: 'Feather Browser v1.5.0',
      proc,
      pid: proc.pid,
      port,
      controlPort,
      baseUrl,
      version,
      dataDir,
      cdpReadyMs,
      extraPids: new Set(),
      async cleanup() {
        killProcessTree(proc.pid);
        for (const p of this.extraPids) killProcessTree(p);
        await waitForExit(proc, 4000);
        await fs.promises.rm(dataDir, { recursive: true, force: true, maxRetries: 15, retryDelay: 200 }).catch(() => {});
      },
    };
  } catch (err) {
    killProcessTree(proc.pid);
    await waitForExit(proc, 2000);
    await fs.promises.rm(dataDir, { recursive: true, force: true, maxRetries: 10, retryDelay: 150 }).catch(() => {});
    throw err;
  }
}

async function launchChrome({ chromeBin, initialUrl = 'about:blank', noSandbox = false }) {
  const port = await getFreePort();
  const userDataDir = await fs.promises.mkdtemp(path.join(os.tmpdir(), 'chrome-v15-suite-'));
  const args = [
    '--headless=new',
    `--remote-debugging-port=${port}`,
    `--user-data-dir=${userDataDir}`,
    '--no-first-run',
    '--no-default-browser-check',
    '--disable-background-networking',
    '--disable-sync',
    '--disable-extensions',
    '--window-size=1024,768',
  ];
  if (noSandbox) args.push('--no-sandbox');
  args.push(initialUrl);

  const tSpawn = performance.now();
  const proc = spawn(chromeBin, args, {
    stdio: ['ignore', 'pipe', 'pipe'],
    detached: process.platform !== 'win32',
    windowsHide: true,
  });

  let stderr = '';
  proc.stderr.on('data', (d) => { stderr += d.toString('utf8'); });

  const earlyExit = new Promise((_, reject) => {
    proc.once('exit', (code) => {
      reject(new Error(`Chrome exited prematurely (code=${code}). stderr=${stderr.slice(0, 400)}`));
    });
  });

  try {
    const { baseUrl, version } = await Promise.race([
      pollCdpVersion(port, 25000, 15),
      earlyExit,
    ]);
    const cdpReadyMs = performance.now() - tSpawn;
    return {
      kind: 'chrome',
      name: 'Google Chrome',
      proc,
      pid: proc.pid,
      port,
      controlPort: null,
      baseUrl,
      version,
      dataDir: userDataDir,
      cdpReadyMs,
      extraPids: new Set(),
      async cleanup() {
        killProcessTree(proc.pid);
        for (const p of this.extraPids) killProcessTree(p);
        await waitForExit(proc, 4000);
        await fs.promises.rm(userDataDir, { recursive: true, force: true, maxRetries: 15, retryDelay: 200 }).catch(() => {});
      },
    };
  } catch (err) {
    killProcessTree(proc.pid);
    await waitForExit(proc, 2000);
    await fs.promises.rm(userDataDir, { recursive: true, force: true, maxRetries: 10, retryDelay: 150 }).catch(() => {});
    throw err;
  }
}

async function createPageTarget(ws, inst, url) {
  // 1. Standard CDP Target.createTarget
  try {
    const { targetId } = await ws.send('Target.createTarget', { url });
    if (targetId) return targetId;
  } catch {}
  // 2. Fallback to DevTools HTTP /json/new (PUT then GET)
  for (const method of ['PUT', 'GET']) {
    try {
      const r = await fetch(`${inst.baseUrl}/json/new?${encodeURIComponent(url)}`, { method });
      if (r.ok) {
        const j = await r.json();
        if (j?.id) return j.id;
      }
    } catch {}
  }
  // 3. Fallback to Feather loopback control API /open?url=... (Windows WebView2 multi-tab)
  if (inst.controlPort) {
    const beforeIds = new Set(
      ((await ws.send('Target.getTargets')).targetInfos ?? []).filter(isBrowsablePageTarget).map((t) => t.targetId),
    );
    await fetch(`http://127.0.0.1:${inst.controlPort}/open?url=${encodeURIComponent(url)}`, { method: 'POST' });
    const deadline = Date.now() + 10000;
    while (Date.now() < deadline) {
      const cur = ((await ws.send('Target.getTargets')).targetInfos ?? []).filter(isBrowsablePageTarget);
      const added = cur.find((t) => !beforeIds.has(t.targetId));
      if (added) return added.targetId;
      await sleep(50);
    }
  }
  throw new Error(`Could not create new page target for ${url}`);
}

async function attachFirstPageTarget(browserWs, inst, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const { targetInfos } = await browserWs.send('Target.getTargets');
    const page = (targetInfos ?? []).find(isBrowsablePageTarget);
    if (page) {
      const { sessionId } = await browserWs.send('Target.attachToTarget', { targetId: page.targetId, flatten: true });
      return { targetId: page.targetId, sessionId };
    }
    await sleep(50);
  }
  const targetId = await createPageTarget(browserWs, inst, 'about:blank');
  const { sessionId } = await browserWs.send('Target.attachToTarget', { targetId, flatten: true });
  return { targetId, sessionId };
}

async function navigateAndWaitLoad(ws, sessionId, url, timeoutMs = 15000) {
  const evIdx = ws.events.length;
  const loadPromise = ws.waitForEvent('Page.loadEventFired', { since: evIdx, sessionId, timeoutMs }).catch(() => null);
  await ws.send('Page.navigate', { url }, sessionId, timeoutMs);
  await loadPromise;
  const deadline = Date.now() + 5000;
  while (Date.now() < deadline) {
    try {
      const state = await ws.evaluate('document.readyState', sessionId, 3000);
      if (state === 'complete') return;
    } catch {}
    await sleep(25);
  }
}

async function getCdpProcessIds(ws) {
  try {
    const info = await ws.send('SystemInfo.getProcessInfo');
    return (info.processInfo ?? []).map((p) => Number(p.id)).filter((id) => Number.isInteger(id) && id > 0);
  } catch {
    return [];
  }
}

// ---------------------------------------------------------------------------
// 6. Pillar 1 — Functional & Browser Capability Matrix (12 Web + 16 CDP)
// ---------------------------------------------------------------------------

async function runPillar1ForBrowser(kind, binPath, server, opts) {
  const label = kind === 'feather' ? 'Feather Browser v1.5.0' : 'Google Chrome';
  console.log(`\n[Pillar 1] Capability Matrix — ${label}`);
  const inst = kind === 'feather'
    ? await launchFeather({ featherBin: binPath, noSandbox: opts.noSandbox })
    : await launchChrome({ chromeBin: binPath, noSandbox: opts.noSandbox });

  const webChecks = [];
  const cdpChecks = [];
  let ws = null;
  const tmpUploadFile = path.join(inst.dataDir, 'bench-upload.txt');
  await fs.promises.writeFile(tmpUploadFile, 'feather-v15-file-upload-payload', 'utf8');

  async function record(list, id, fn) {
    const t0 = performance.now();
    try {
      const detail = await fn();
      const ms = round1(performance.now() - t0);
      list.push({ id, ok: true, ms, detail: typeof detail === 'string' ? detail : JSON.stringify(detail) });
      console.log(`  PASS  ${id.padEnd(32)} (${String(ms).padStart(6)} ms)`);
    } catch (err) {
      const ms = round1(performance.now() - t0);
      const error = String(err?.message ?? err);
      list.push({ id, ok: false, ms, error });
      console.log(`  FAIL  ${id.padEnd(32)} (${String(ms).padStart(6)} ms)  ${error.slice(0, 140)}`);
    }
  }

  try {
    ws = await connectCdp(inst.version.webSocketDebuggerUrl);
    const { sessionId } = await attachFirstPageTarget(ws, inst);
    await ws.send('Page.enable', {}, sessionId);
    await ws.send('Runtime.enable', {}, sessionId);
    await ws.send('DOM.enable', {}, sessionId);
    await ws.send('Network.enable', {}, sessionId);

    await navigateAndWaitLoad(ws, sessionId, `${server.baseUrl}/capability`);

    // ---- Web Platform (12 checks) ----

    await record(webChecks, 'html5_dom', async () => {
      const res = await ws.evaluate(`(() => {
        const box = document.getElementById('dom-sandbox');
        box.dataset.bench = 'v15';
        box.classList.add('mutated');
        const p = document.createElement('p');
        p.className = 'item';
        p.textContent = 'Item C';
        box.appendChild(p);
        const count = box.querySelectorAll('.item').length;
        const ok = box.dataset.initial === 'yes' && box.dataset.bench === 'v15' && box.classList.contains('mutated') && count === 3;
        return { ok, count };
      })()`, sessionId);
      if (!res?.ok) throw new Error(`DOM check failed: ${JSON.stringify(res)}`);
      return `items=${res.count}`;
    });

    await record(webChecks, 'shadow_dom', async () => {
      const res = await ws.evaluate(`(() => {
        const host = document.createElement('div');
        host.id = 'shadow-host-test';
        const span = document.createElement('span');
        span.className = 'projected';
        span.textContent = 'Projected Text';
        host.appendChild(span);
        document.getElementById('shadow-mount').appendChild(host);
        const sr = host.attachShadow({ mode: 'open' });
        sr.innerHTML = '<style>:host{display:block;} .inner{color:rgb(15, 118, 110);}</style><div class="inner"><slot></slot></div>';
        const slot = sr.querySelector('slot');
        const assigned = slot && slot.assignedElements ? slot.assignedElements() : [];
        const inner = sr.querySelector('.inner');
        return {
          mode: sr.mode,
          assignedCount: assigned.length,
          assignedText: assigned[0]?.textContent || '',
          hasInner: !!inner,
        };
      })()`, sessionId);
      if (res?.mode !== 'open' || res.assignedCount !== 1 || res.assignedText !== 'Projected Text' || !res.hasInner) {
        throw new Error(`Shadow DOM failed: ${JSON.stringify(res)}`);
      }
      return `mode=${res.mode}, assigned=${res.assignedCount}`;
    });

    await record(webChecks, 'css_flex_grid', async () => {
      const res = await ws.evaluate(`(() => {
        const f1 = document.getElementById('flex-1').getBoundingClientRect();
        const f2 = document.getElementById('flex-2').getBoundingClientRect();
        const g1 = document.getElementById('grid-1').getBoundingClientRect();
        const g2 = document.getElementById('grid-2').getBoundingClientRect();
        const g3 = document.getElementById('grid-3').getBoundingClientRect();
        return {
          flexNonZero: f1.width > 0 && f1.height > 0 && f2.width > 0,
          flexOrdered: f2.left > f1.left,
          gridNonZero: g1.width > 0 && g1.height > 0,
          gridCols: g2.left > g1.left,
          gridRows: g3.top > g1.top,
        };
      })()`, sessionId);
      if (!res?.flexNonZero || !res.flexOrdered || !res.gridNonZero || !res.gridCols || !res.gridRows) {
        throw new Error(`Flex/Grid geometry failed: ${JSON.stringify(res)}`);
      }
      return 'flex-row + 2x2 grid geometry verified';
    });

    await record(webChecks, 'canvas_2d', async () => {
      const res = await ws.evaluate(`(() => {
        const c = document.getElementById('bench-canvas');
        const ctx = c.getContext('2d');
        ctx.fillStyle = '#e11d48';
        ctx.fillRect(0, 0, 120, 60);
        const px = ctx.getImageData(20, 20, 1, 1).data;
        return { r: px[0], g: px[1], b: px[2], a: px[3] };
      })()`, sessionId);
      if (!(res && res.r > 200 && res.g < 60 && res.b < 100 && res.a === 255)) {
        throw new Error(`Canvas 2D readback mismatch: ${JSON.stringify(res)}`);
      }
      return `rgba(${res.r},${res.g},${res.b},${res.a})`;
    });

    await record(webChecks, 'svg_inline', async () => {
      const res = await ws.evaluate(`(() => {
        const svg = document.getElementById('bench-svg');
        const rect = svg.getBoundingClientRect();
        const circles = svg.querySelectorAll('circle').length;
        return { w: rect.width, h: rect.height, viewBox: svg.getAttribute('viewBox'), circles };
      })()`, sessionId);
      if (!(res && res.w > 0 && res.h > 0 && res.viewBox === '0 0 120 60' && res.circles === 2)) {
        throw new Error(`SVG check failed: ${JSON.stringify(res)}`);
      }
      return `${Math.round(res.w)}x${Math.round(res.h)}, circles=${res.circles}`;
    });

    await record(webChecks, 'forms_controls', async () => {
      const res = await ws.evaluate(`(() => {
        document.getElementById('form-text').value = 'agent-query';
        document.getElementById('form-select').value = 'enterprise';
        document.getElementById('form-check').checked = true;
        document.getElementById('form-radio-b').checked = true;
        document.getElementById('bench-form').dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
        return window.__formSubmitted;
      })()`, sessionId);
      if (res?.text !== 'agent-query' || res?.select !== 'enterprise' || res?.checked !== true || res?.radio !== 'b') {
        throw new Error(`Form controls failed: ${JSON.stringify(res)}`);
      }
      return `text=${res.text}, select=${res.select}, radio=${res.radio}`;
    });

    await record(webChecks, 'same_origin_iframe', async () => {
      const res = await ws.evaluate(`(async () => {
        const fr = document.getElementById('bench-iframe');
        for (let i = 0; i < 40; i++) {
          if (fr.contentDocument && fr.contentDocument.getElementById('frame-btn')) break;
          await new Promise(r => setTimeout(r, 50));
        }
        const doc = fr.contentDocument;
        const text = doc.getElementById('frame-text').textContent;
        doc.getElementById('frame-btn').click();
        const out = doc.getElementById('frame-out').textContent;
        return { text, out };
      })()`, sessionId);
      if (!res?.text?.includes('Inside same-origin iframe') || res.out !== 'frame-clicked') {
        throw new Error(`Iframe interaction failed: ${JSON.stringify(res)}`);
      }
      return `out=${res.out}`;
    });

    await record(webChecks, 'web_storage', async () => {
      const res = await ws.evaluate(`(() => {
        localStorage.setItem('bench_ls', 'val_ls');
        sessionStorage.setItem('bench_ss', 'val_ss');
        const ls1 = localStorage.getItem('bench_ls');
        const ss1 = sessionStorage.getItem('bench_ss');
        localStorage.removeItem('bench_ls');
        sessionStorage.removeItem('bench_ss');
        return { ls1, ss1, ls2: localStorage.getItem('bench_ls'), ss2: sessionStorage.getItem('bench_ss') };
      })()`, sessionId);
      if (res?.ls1 !== 'val_ls' || res?.ss1 !== 'val_ss' || res?.ls2 !== null || res?.ss2 !== null) {
        throw new Error(`Web Storage failed: ${JSON.stringify(res)}`);
      }
      return 'localStorage + sessionStorage CRUD ok';
    });

    await record(webChecks, 'cookies_http_dom', async () => {
      await navigateAndWaitLoad(ws, sessionId, `${server.baseUrl}/cookie-set`);
      const res = await ws.evaluate(`(() => {
        const hasHttp = document.cookie.includes('bench_http=http_val_42');
        document.cookie = 'bench_js=js_val_99; path=/';
        const hasBoth = document.cookie.includes('bench_http=http_val_42') && document.cookie.includes('bench_js=js_val_99');
        return { hasHttp, hasBoth, raw: document.cookie };
      })()`, sessionId);
      await navigateAndWaitLoad(ws, sessionId, `${server.baseUrl}/capability`);
      if (!res?.hasHttp || !res?.hasBoth) {
        throw new Error(`Cookie round-trip failed: ${JSON.stringify(res)}`);
      }
      return 'HTTP Set-Cookie + document.cookie ok';
    });

    await record(webChecks, 'fetch_cors_json', async () => {
      const res = await ws.evaluate(`(async () => {
        const g = await fetch('/api/data');
        const cors = g.headers.get('access-control-allow-origin');
        const gJson = await g.json();
        const p = await fetch('/api/echo', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ ping: 'feather-v15' })
        });
        const pJson = await p.json();
        return { cors, ok: gJson.ok, echoPing: pJson.received?.ping };
      })()`, sessionId);
      if (res?.cors !== '*' || res?.ok !== true || res?.echoPing !== 'feather-v15') {
        throw new Error(`fetch/CORS failed: ${JSON.stringify(res)}`);
      }
      return `CORS=${res.cors}, POST echo ok`;
    });

    await record(webChecks, 'websocket_echo', async () => {
      const res = await ws.evaluate(`(new Promise((resolve, reject) => {
        if (typeof WebSocket !== 'function') return reject(new Error('WebSocket constructor unavailable'));
        const timer = setTimeout(() => reject(new Error('WebSocket echo timeout')), 4000);
        const sock = new WebSocket(${JSON.stringify(server.wsUrl)});
        sock.onopen = () => sock.send('hello-ws-v15');
        sock.onmessage = (ev) => {
          clearTimeout(timer);
          const msg = String(ev.data);
          try { sock.close(); } catch {}
          resolve(msg);
        };
        sock.onerror = () => {
          clearTimeout(timer);
          reject(new Error('WebSocket connection error'));
        };
      }))`, sessionId, 6000);
      if (res !== 'echo:hello-ws-v15') {
        throw new Error(`Unexpected WS echo: ${JSON.stringify(res)}`);
      }
      return res;
    });

    await record(webChecks, 'es2023_js', async () => {
      const res = await ws.evaluate(`(async () => {
        const [a, b] = await Promise.all([Promise.resolve(20), Promise.resolve(22)]);
        const big = (BigInt('9007199254740993') + 2n).toString();
        const prox = new Proxy({ v: 7 }, { get(t, k) { return k === 'v' ? t[k] * 6 : t[k]; } });
        const fmt = new Intl.NumberFormat('en-US', { style: 'currency', currency: 'USD' }).format(1234.5);
        const u = new URL('/path?k=v', 'https://feather.dev');
        const cloned = structuredClone({ arr: [1, 2], nested: { ok: true } });
        return { sum: a + b, big, prox: prox.v, fmt, host: u.hostname, param: u.searchParams.get('k'), clonedOk: cloned.nested.ok && cloned.arr.length === 2 };
      })()`, sessionId);
      if (
        res?.sum !== 42 ||
        res?.big !== '9007199254740995' ||
        res?.prox !== 42 ||
        !String(res?.fmt).includes('1,234.50') ||
        res?.host !== 'feather.dev' ||
        res?.param !== 'v' ||
        !res?.clonedOk
      ) {
        throw new Error(`ES2023 check failed: ${JSON.stringify(res)}`);
      }
      return `BigInt+Proxy+Intl(${res.fmt})+URL+structuredClone`;
    });

    // ---- Chromium CDP v1.5 Parity (16 checks) ----

    await record(cdpChecks, 'cdp_navigate_events', async () => {
      const evIdx = ws.events.length;
      await ws.send('Page.navigate', { url: `${server.baseUrl}/next` }, sessionId);
      await ws.waitForEvent('Page.loadEventFired', { since: evIdx, sessionId, timeoutMs: 10000 });
      const title = await ws.evaluate('document.title', sessionId);
      if (title !== 'Next Page') throw new Error(`Expected title "Next Page", got "${title}"`);
      return `Page.loadEventFired, title="${title}"`;
    });

    await record(cdpChecks, 'cdp_set_document_content', async () => {
      const ft = await ws.send('Page.getFrameTree', {}, sessionId);
      const frameId = ft.frameTree?.frame?.id;
      if (!frameId) throw new Error('Page.getFrameTree returned no frame.id');
      await ws.send('Page.setDocumentContent', {
        frameId,
        html: '<!doctype html><html><head><title>Injected Live</title></head><body><h1 id="inj">CDP Live Content</h1></body></html>',
      }, sessionId);
      const text = await ws.evaluate('document.getElementById("inj")?.textContent', sessionId);
      await navigateAndWaitLoad(ws, sessionId, `${server.baseUrl}/capability`);
      if (text !== 'CDP Live Content') throw new Error(`Expected "CDP Live Content", got "${text}"`);
      return `rendered "${text}"`;
    });

    await record(cdpChecks, 'cdp_screenshot_png', async () => {
      const shot = await ws.send('Page.captureScreenshot', { format: 'png' }, sessionId);
      if (!shot?.data) throw new Error('Empty screenshot data');
      const buf = Buffer.from(shot.data, 'base64');
      const info = inspectPngBuffer(buf);
      if (!info.valid) throw new Error(`Invalid/uniform PNG: ${JSON.stringify(info)}`);
      return `${info.width}x${info.height}, ${round1(info.bytes / 1024)} KB, colors>=${info.uniqueColors}`;
    });

    await record(cdpChecks, 'cdp_print_to_pdf', async () => {
      const pdf = await ws.send('Page.printToPDF', { printBackground: true }, sessionId);
      if (!pdf?.data) throw new Error('Empty PDF data');
      const buf = Buffer.from(pdf.data, 'base64');
      const head = buf.subarray(0, 8).toString('latin1');
      const tail = buf.subarray(Math.max(0, buf.length - 64)).toString('latin1');
      if (!head.startsWith('%PDF-') || !buf.toString('latin1').includes('%%EOF') || buf.length < 400) {
        throw new Error(`Invalid PDF: head=${head}, tail=${tail.trim()}, len=${buf.length}`);
      }
      return `${head.trim()}, ${round1(buf.length / 1024)} KB`;
    });

    await record(cdpChecks, 'cdp_runtime_await_promise', async () => {
      const r = await ws.send('Runtime.evaluate', {
        expression: 'new Promise(res => setTimeout(() => res({ ok: true, value: 42 }), 30))',
        awaitPromise: true,
        returnByValue: true,
      }, sessionId);
      if (r?.result?.value?.value !== 42) throw new Error(`Unexpected awaitPromise result: ${JSON.stringify(r)}`);
      return 'resolved { ok: true, value: 42 }';
    });

    await record(cdpChecks, 'cdp_runtime_call_function_on', async () => {
      const obj = await ws.send('Runtime.evaluate', {
        expression: '({ tag: "feather", base: 20 })',
        returnByValue: false,
      }, sessionId);
      const objectId = obj?.result?.objectId;
      if (!objectId) throw new Error(`Missing objectId: ${JSON.stringify(obj)}`);
      try {
        const res = await ws.send('Runtime.callFunctionOn', {
          objectId,
          functionDeclaration: 'function(add) { return this.tag + ":" + (this.base + add); }',
          arguments: [{ value: 22 }],
          returnByValue: true,
        }, sessionId);
        if (res?.result?.value !== 'feather:42') {
          throw new Error(`Unexpected callFunctionOn result: ${JSON.stringify(res)}`);
        }
        return res.result.value;
      } finally {
        await ws.send('Runtime.releaseObject', { objectId }, sessionId).catch(() => {});
      }
    });

    await record(cdpChecks, 'cdp_runtime_console_exception', async () => {
      const evIdx = ws.events.length;
      await ws.evaluate('console.log("cdp-marker-log", 123)', sessionId);
      const logEv = await ws.waitForEvent('Runtime.consoleAPICalled', {
        since: evIdx,
        sessionId,
        predicate: (ev) => JSON.stringify(ev.params ?? {}).includes('cdp-marker-log'),
        timeoutMs: 5000,
      });
      const exRes = await ws.send('Runtime.evaluate', {
        expression: '(() => { throw new TypeError("cdp-expected-error"); })()',
        returnByValue: true,
      }, sessionId);
      const exStr = JSON.stringify(exRes.exceptionDetails ?? {});
      if (!logEv || !exRes.exceptionDetails || !exStr.includes('cdp-expected-error')) {
        throw new Error(`Console/exception mismatch: ex=${exStr}`);
      }
      return 'consoleAPICalled + exceptionDetails captured';
    });

    await record(cdpChecks, 'cdp_dom_describe_focus', async () => {
      const doc = await ws.send('DOM.getDocument', { depth: 3 }, sessionId);
      const q = await ws.send('DOM.querySelector', { nodeId: doc.root.nodeId, selector: '#key-input' }, sessionId);
      if (!q.nodeId) throw new Error('#key-input not found');
      const desc = await ws.send('DOM.describeNode', { nodeId: q.nodeId }, sessionId);
      const nodeName = String(desc?.node?.nodeName ?? desc?.node?.localName ?? '').toUpperCase();
      if (nodeName !== 'INPUT') throw new Error(`Expected INPUT node, got ${JSON.stringify(desc)}`);
      await ws.send('DOM.focus', { nodeId: q.nodeId }, sessionId);
      const activeId = await ws.evaluate('document.activeElement?.id', sessionId);
      if (activeId !== 'key-input') throw new Error(`Expected activeElement=key-input, got ${activeId}`);
      return `describeNode=${nodeName}, focused=#${activeId}`;
    });

    await record(cdpChecks, 'cdp_dom_file_upload', async () => {
      const doc = await ws.send('DOM.getDocument', { depth: 3 }, sessionId);
      const q = await ws.send('DOM.querySelector', { nodeId: doc.root.nodeId, selector: '#file-input' }, sessionId);
      if (!q.nodeId) throw new Error('#file-input not found');
      await ws.send('DOM.setFileInputFiles', { nodeId: q.nodeId, files: [tmpUploadFile] }, sessionId);
      const fileName = await ws.evaluate('document.getElementById("file-input").files[0]?.name', sessionId);
      if (fileName !== 'bench-upload.txt') throw new Error(`Expected bench-upload.txt, got ${fileName}`);
      return `attached ${fileName}`;
    });

    await record(cdpChecks, 'cdp_network_response_body', async () => {
      const evIdx = ws.events.length;
      const evalPromise = ws.evaluate('fetch("/api/data?cdp_body=1").then(r => r.text())', sessionId);
      const respEv = await ws.waitForEvent('Network.responseReceived', {
        since: evIdx,
        sessionId,
        predicate: (ev) => String(ev.params?.response?.url ?? '').includes('cdp_body=1'),
        timeoutMs: 8000,
      });
      const reqId = respEv.params.requestId;
      await ws.waitForEvent('Network.loadingFinished', {
        since: evIdx,
        sessionId,
        predicate: (ev) => ev.params?.requestId === reqId,
        timeoutMs: 8000,
      }).catch(() => {});
      await evalPromise;
      const bodyRes = await ws.send('Network.getResponseBody', { requestId: reqId }, sessionId);
      const rawBody = bodyRes.base64Encoded ? Buffer.from(bodyRes.body, 'base64').toString('utf8') : bodyRes.body;
      const parsed = JSON.parse(rawBody);
      if (parsed.service !== 'feather-bench') throw new Error(`Unexpected response body: ${rawBody}`);
      return `requestId=${reqId}, service=${parsed.service}`;
    });

    await record(cdpChecks, 'cdp_network_cookies_crud', async () => {
      await ws.send('Network.setCookie', {
        name: 'cdp_crud_tok',
        value: 'v15_value',
        url: server.baseUrl,
      }, sessionId);
      const afterSet = await ws.send('Network.getCookies', { urls: [server.baseUrl] }, sessionId);
      const found = (afterSet.cookies ?? []).find((c) => c.name === 'cdp_crud_tok' && c.value === 'v15_value');
      if (!found) throw new Error(`Cookie not found after setCookie: ${JSON.stringify(afterSet)}`);
      await ws.send('Network.deleteCookies', { name: 'cdp_crud_tok', url: server.baseUrl }, sessionId);
      const afterDel = await ws.send('Network.getCookies', { urls: [server.baseUrl] }, sessionId);
      const stillThere = (afterDel.cookies ?? []).find((c) => c.name === 'cdp_crud_tok');
      if (stillThere) throw new Error('Cookie still present after deleteCookies');
      return 'setCookie -> getCookies -> deleteCookies ok';
    });

    await record(cdpChecks, 'cdp_network_extra_headers', async () => {
      await ws.send('Network.setExtraHTTPHeaders', {
        headers: { 'X-Bench-Suite': 'feather-v15-header' },
      }, sessionId);
      try {
        const hdrs = await ws.evaluate('fetch("/api/headers").then(r => r.json())', sessionId);
        if (hdrs?.['x-bench-suite'] !== 'feather-v15-header') {
          throw new Error(`Extra header not echoed: ${JSON.stringify(hdrs)}`);
        }
        return 'X-Bench-Suite echoed by server';
      } finally {
        await ws.send('Network.setExtraHTTPHeaders', { headers: {} }, sessionId).catch(() => {});
      }
    });

    await record(cdpChecks, 'cdp_fetch_intercept_mock', async () => {
      await ws.send('Fetch.enable', {
        patterns: [{ urlPattern: '*mock-*' }],
      }, sessionId);
      const off = ws.onEvent((ev) => {
        if (ev.method !== 'Fetch.requestPaused' || ev.sessionId !== sessionId) return;
        const reqId = ev.params?.requestId;
        const url = String(ev.params?.request?.url ?? '');
        if (url.includes('mock-json')) {
          ws.send('Fetch.fulfillRequest', {
            requestId: reqId,
            responseCode: 201,
            responseHeaders: [
              { name: 'Content-Type', value: 'application/json' },
              { name: 'X-Mocked', value: 'v15-ok' },
            ],
            body: Buffer.from(JSON.stringify({ mocked: true, code: 15 })).toString('base64'),
          }, sessionId).catch(() => {});
        } else if (url.includes('mock-abort')) {
          ws.send('Fetch.failRequest', {
            requestId: reqId,
            errorReason: 'Failed',
          }, sessionId).catch(() => {});
        } else {
          ws.send('Fetch.continueRequest', { requestId: reqId }, sessionId).catch(() => {});
        }
      });
      try {
        const mockJson = await ws.evaluate(`(async () => {
          const r = await fetch('/mock-json');
          return { status: r.status, hdr: r.headers.get('x-mocked'), data: await r.json() };
        })()`, sessionId, 8000);
        const mockAbort = await ws.evaluate(`fetch('/mock-abort').then(() => 'unexpected-ok', () => 'aborted-ok')`, sessionId, 8000);
        if (mockJson?.status !== 201 || mockJson?.hdr !== 'v15-ok' || mockJson?.data?.mocked !== true || mockAbort !== 'aborted-ok') {
          throw new Error(`Fetch mock mismatch: json=${JSON.stringify(mockJson)}, abort=${mockAbort}`);
        }
        return 'fulfillRequest(201 JSON) + failRequest(abort) ok';
      } finally {
        off();
        await ws.send('Fetch.disable', {}, sessionId).catch(() => {});
      }
    });

    await record(cdpChecks, 'cdp_emulation_ua_media', async () => {
      await ws.send('Emulation.setUserAgentOverride', { userAgent: 'FeatherBenchUA/1.5' }, sessionId);
      await ws.send('Emulation.setEmulatedMedia', {
        features: [{ name: 'prefers-color-scheme', value: 'dark' }],
      }, sessionId);
      try {
        const res = await ws.evaluate(`({
          ua: navigator.userAgent,
          dark: window.matchMedia('(prefers-color-scheme: dark)').matches
        })`, sessionId);
        if (res?.ua !== 'FeatherBenchUA/1.5' || res?.dark !== true) {
          throw new Error(`UA/Media emulation failed: ${JSON.stringify(res)}`);
        }
        return `ua=${res.ua}, dark=${res.dark}`;
      } finally {
        await ws.send('Emulation.setEmulatedMedia', { features: [] }, sessionId).catch(() => {});
      }
    });

    await record(cdpChecks, 'cdp_emulation_tz_locale_geo', async () => {
      await ws.send('Browser.grantPermissions', {
        origin: server.baseUrl,
        permissions: ['geolocation'],
      }).catch(() => {});
      await ws.send('Emulation.setTimezoneOverride', { timezoneId: 'America/New_York' }, sessionId);
      await ws.send('Emulation.setLocaleOverride', { locale: 'fr-FR' }, sessionId);
      await ws.send('Emulation.setGeolocationOverride', {
        latitude: 37.7749,
        longitude: -122.4194,
        accuracy: 15,
      }, sessionId);
      try {
        const res = await ws.evaluate(`(new Promise((resolve) => {
          const tz = Intl.DateTimeFormat().resolvedOptions().timeZone;
          const loc = Intl.DateTimeFormat().resolvedOptions().locale;
          const t = setTimeout(() => resolve({ tz, loc, geoErr: 'timeout' }), 4000);
          navigator.geolocation.getCurrentPosition(
            (p) => { clearTimeout(t); resolve({ tz, loc, lat: p.coords.latitude, lon: p.coords.longitude }); },
            (e) => { clearTimeout(t); resolve({ tz, loc, geoErr: e.message || String(e.code) }); }
          );
        }))`, sessionId, 6000);
        const latOk = typeof res?.lat === 'number' && Math.abs(res.lat - 37.7749) < 0.01;
        const lonOk = typeof res?.lon === 'number' && Math.abs(res.lon - -122.4194) < 0.01;
        const locOk = typeof res?.loc === 'string' && res.loc.toLowerCase().startsWith('fr');
        if (res?.tz !== 'America/New_York' || !locOk || !latOk || !lonOk) {
          throw new Error(`TZ/Locale/Geo mismatch: ${JSON.stringify(res)}`);
        }
        return `tz=${res.tz}, locale=${res.loc}, geo=(${res.lat.toFixed(2)},${res.lon.toFixed(2)})`;
      } finally {
        await ws.send('Emulation.clearGeolocationOverride', {}, sessionId).catch(() => {});
        await ws.send('Emulation.setTimezoneOverride', { timezoneId: '' }, sessionId).catch(() => {});
        await ws.send('Emulation.setLocaleOverride', { locale: '' }, sessionId).catch(() => {});
      }
    });

    await record(cdpChecks, 'cdp_dialogs_and_input', async () => {
      // 1. Mouse click via Input.dispatchMouseEvent
      const rect = await ws.evaluate(`(() => {
        const r = document.getElementById('click-target').getBoundingClientRect();
        return { x: Math.round(r.left + r.width / 2), y: Math.round(r.top + r.height / 2) };
      })()`, sessionId);
      await ws.send('Input.dispatchMouseEvent', { type: 'mousePressed', x: rect.x, y: rect.y, button: 'left', clickCount: 1 }, sessionId);
      await ws.send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: rect.x, y: rect.y, button: 'left', clickCount: 1 }, sessionId);
      const clickOut = await ws.evaluate('document.getElementById("click-out").textContent', sessionId);
      if (clickOut !== 'clicked-ok') throw new Error(`Mouse click failed: clickOut=${clickOut}`);

      // 2. Keyboard typing via Input.dispatchKeyEvent
      await ws.evaluate('(() => { const el = document.getElementById("key-input"); el.value = ""; el.focus(); })()', sessionId);
      for (const ch of ['a', 'b']) {
        await ws.send('Input.dispatchKeyEvent', { type: 'keyDown', key: ch, text: ch, unmodifiedText: ch }, sessionId);
        await ws.send('Input.dispatchKeyEvent', { type: 'keyUp', key: ch }, sessionId);
      }
      const typedVal = await ws.evaluate('document.getElementById("key-input").value', sessionId);
      if (typedVal !== 'ab') throw new Error(`Key dispatch failed: value="${typedVal}"`);

      // 3. JavaScript dialogs (confirm + prompt)
      const dialogEvents = [];
      const off = ws.onEvent((ev) => {
        if (ev.method === 'Page.javascriptDialogOpening' && ev.sessionId === sessionId) {
          dialogEvents.push(ev.params?.type ?? 'unknown');
          ws.send('Page.handleJavaScriptDialog', { accept: true, promptText: 'FeatherAgent' }, sessionId).catch(() => {});
        }
      });
      try {
        const confirmRes = await ws.evaluate('window.confirm("Proceed?")', sessionId, 6000);
        const promptRes = await ws.evaluate('window.prompt("Name?", "guest")', sessionId, 6000);
        await sleep(50);
        if (confirmRes !== true || promptRes !== 'FeatherAgent' || dialogEvents.length < 2) {
          throw new Error(`Dialog check failed: confirm=${confirmRes}, prompt=${promptRes}, events=${JSON.stringify(dialogEvents)}`);
        }
        return `mouse+key("${typedVal}") + dialogs(${dialogEvents.join(',')})`;
      } finally {
        off();
      }
    });
  } finally {
    if (ws) ws.close();
    await inst.cleanup();
  }

  const webPassed = webChecks.filter((c) => c.ok).length;
  const cdpPassed = cdpChecks.filter((c) => c.ok).length;
  return {
    version: inst.version?.Browser ?? null,
    web_platform: { passed: webPassed, total: webChecks.length, checks: webChecks },
    cdp_v15: { passed: cdpPassed, total: cdpChecks.length, checks: cdpChecks },
    total_passed: webPassed + cdpPassed,
    total_checks: webChecks.length + cdpChecks.length,
  };
}

// ---------------------------------------------------------------------------
// 7. Pillar 2 — AI Agent End-to-End Workflow & Cold-Start Latency
// ---------------------------------------------------------------------------

async function runPillar2ForBrowser(kind, binPath, server, opts) {
  const label = kind === 'feather' ? 'Feather Browser v1.5.0' : 'Google Chrome';
  console.log(`\n[Pillar 2] Latency & 7-Step AI Agent Workflow (${opts.runs} run(s)) — ${label}`);

  const samples = {
    cold_start_cdp_ready_ms: [],
    cold_start_first_page_ms: [],
    agent_e2e_workflow_ms: [],
    op_navigate_ms: [],
    op_dom_extract_ms: [],
    op_screenshot_ms: [],
    op_pdf_export_ms: [],
    op_fetch_mock_ms: [],
  };

  for (let r = 0; r < opts.runs; r++) {
    const t0 = performance.now();
    const inst = kind === 'feather'
      ? await launchFeather({ featherBin: binPath, noSandbox: opts.noSandbox })
      : await launchChrome({ chromeBin: binPath, noSandbox: opts.noSandbox });
    let ws = null;
    try {
      const cdpReadyMs = inst.cdpReadyMs;
      ws = await connectCdp(inst.version.webSocketDebuggerUrl);
      const { sessionId } = await attachFirstPageTarget(ws, inst);
      await ws.send('Page.enable', {}, sessionId);
      await navigateAndWaitLoad(ws, sessionId, `${server.baseUrl}/agent-workflow`);
      await ws.evaluate('document.querySelectorAll("tr").length', sessionId);
      const firstPageMs = performance.now() - t0;
      samples.cold_start_cdp_ready_ms.push(round1(cdpReadyMs));
      samples.cold_start_first_page_ms.push(round1(firstPageMs));
    } finally {
      if (ws) ws.close();
      await inst.cleanup();
    }
  }

  const inst = kind === 'feather'
    ? await launchFeather({ featherBin: binPath, noSandbox: opts.noSandbox })
    : await launchChrome({ chromeBin: binPath, noSandbox: opts.noSandbox });
  let ws = null;
  try {
    ws = await connectCdp(inst.version.webSocketDebuggerUrl);
    const { sessionId } = await attachFirstPageTarget(ws, inst);
    await ws.send('Page.enable', {}, sessionId);
    await ws.send('Runtime.enable', {}, sessionId);
    await ws.send('Network.enable', {}, sessionId);

    await navigateAndWaitLoad(ws, sessionId, `${server.baseUrl}/agent-workflow`);

    for (let r = 0; r < opts.runs; r++) {
      const tE2e = performance.now();

      // Step 1: Navigate
      const tNav = performance.now();
      await navigateAndWaitLoad(ws, sessionId, `${server.baseUrl}/agent-workflow?run=${r}`);
      samples.op_navigate_ms.push(round1(performance.now() - tNav));

      // Step 2: Extract interactive outline/text
      const tExt = performance.now();
      const outline = await ws.evaluate(`(() => {
        const links = Array.from(document.querySelectorAll('a')).map(a => ({ text: a.textContent.trim(), href: a.href }));
        const inputs = Array.from(document.querySelectorAll('input,select,button')).map(el => ({ tag: el.tagName, id: el.id }));
        const text = (document.body.innerText || document.body.textContent || '').trim();
        return { links: links.length, inputs: inputs.length, chars: text.length };
      })()`, sessionId);
      if (!outline || outline.links < 5) throw new Error('Workflow outline extraction failed');
      samples.op_dom_extract_ms.push(round1(performance.now() - tExt));

      // Step 3: Fill & submit form
      const wfStatus = await ws.evaluate(`(() => {
        document.getElementById('wf-query').value = 'ORD-${r}';
        document.getElementById('wf-priority').value = 'urgent';
        document.getElementById('wf-form').dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
        return document.getElementById('wf-status').textContent;
      })()`, sessionId);
      if (wfStatus !== `dispatched:ORD-${r}:urgent`) throw new Error(`Form submit failed: ${wfStatus}`);

      // Step 4: Intercept/mock API via Fetch.*
      const tMock = performance.now();
      await ws.send('Fetch.enable', { patterns: [{ urlPattern: '*workflow-mock*' }] }, sessionId);
      const off = ws.onEvent((ev) => {
        if (ev.method !== 'Fetch.requestPaused' || ev.sessionId !== sessionId) return;
        ws.send('Fetch.fulfillRequest', {
          requestId: ev.params.requestId,
          responseCode: 200,
          responseHeaders: [{ name: 'Content-Type', value: 'application/json' }],
          body: Buffer.from(JSON.stringify({ mocked: true, run: r })).toString('base64'),
        }, sessionId).catch(() => {});
      });
      try {
        const mocked = await ws.evaluate(`fetch('/workflow-mock?r=${r}').then(res => res.json())`, sessionId);
        if (!mocked?.mocked) throw new Error('Workflow Fetch mock failed');
      } finally {
        off();
        await ws.send('Fetch.disable', {}, sessionId).catch(() => {});
      }
      samples.op_fetch_mock_ms.push(round1(performance.now() - tMock));

      // Step 5: Capture viewport PNG
      const tShot = performance.now();
      const shot = await ws.send('Page.captureScreenshot', { format: 'png' }, sessionId);
      if (!shot?.data) throw new Error('Workflow screenshot failed');
      samples.op_screenshot_ms.push(round1(performance.now() - tShot));

      // Step 6: Export PDF
      const tPdf = performance.now();
      const pdf = await ws.send('Page.printToPDF', { printBackground: true }, sessionId);
      if (!pdf?.data) throw new Error('Workflow PDF failed');
      samples.op_pdf_export_ms.push(round1(performance.now() - tPdf));

      // Step 7: Inspect network response body
      const evIdx = ws.events.length;
      const fetchP = ws.evaluate(`fetch('/api/workflow-data?run=${r}').then(res => res.text())`, sessionId);
      const respEv = await ws.waitForEvent('Network.responseReceived', {
        since: evIdx,
        sessionId,
        predicate: (ev) => String(ev.params?.response?.url ?? '').includes(`workflow-data?run=${r}`),
        timeoutMs: 8000,
      });
      const reqId = respEv.params.requestId;
      await ws.waitForEvent('Network.loadingFinished', {
        since: evIdx,
        sessionId,
        predicate: (ev) => ev.params?.requestId === reqId,
        timeoutMs: 8000,
      }).catch(() => {});
      await fetchP;
      const body = await ws.send('Network.getResponseBody', { requestId: reqId }, sessionId);
      if (!body?.body) throw new Error('Workflow getResponseBody failed');

      samples.agent_e2e_workflow_ms.push(round1(performance.now() - tE2e));
    }
  } finally {
    if (ws) ws.close();
    await inst.cleanup();
  }

  const result = {
    cold_start_cdp_ready_ms: round1(median(samples.cold_start_cdp_ready_ms)),
    cold_start_first_page_ms: round1(median(samples.cold_start_first_page_ms)),
    agent_e2e_workflow_ms: round1(median(samples.agent_e2e_workflow_ms)),
    op_navigate_ms: round1(median(samples.op_navigate_ms)),
    op_dom_extract_ms: round1(median(samples.op_dom_extract_ms)),
    op_screenshot_ms: round1(median(samples.op_screenshot_ms)),
    op_pdf_export_ms: round1(median(samples.op_pdf_export_ms)),
    op_fetch_mock_ms: round1(median(samples.op_fetch_mock_ms)),
    samples,
  };
  console.log(
    `  Cold CDP: ${result.cold_start_cdp_ready_ms} ms | First Page: ${result.cold_start_first_page_ms} ms | 7-Step E2E: ${result.agent_e2e_workflow_ms} ms`,
  );
  console.log(
    `  Ops (ms): nav=${result.op_navigate_ms}, extract=${result.op_dom_extract_ms}, shot=${result.op_screenshot_ms}, pdf=${result.op_pdf_export_ms}, mock=${result.op_fetch_mock_ms}`,
  );
  return result;
}

// ---------------------------------------------------------------------------
// 8. Pillar 3 — Fleet Density & Horizontal Tab Scaling
// ---------------------------------------------------------------------------

async function waitForTabReady(ws, targetId, timeoutMs = 12000) {
  const { sessionId } = await ws.send('Target.attachToTarget', { targetId, flatten: true });
  const deadline = Date.now() + timeoutMs;
  try {
    while (Date.now() < deadline) {
      try {
        const ready = await ws.evaluate('Boolean(window.__tabReady && document.readyState === "complete")', sessionId, 3000);
        if (ready) return true;
      } catch {}
      await sleep(50);
    }
    return false;
  } finally {
    await ws.send('Target.detachFromTarget', { sessionId }).catch(() => {});
  }
}

async function runPillar3ForBrowser(kind, binPath, server, sampler, opts) {
  const label = kind === 'feather' ? 'Feather Browser v1.5.0' : 'Google Chrome';
  const tabCounts = opts.tabs;
  console.log(`\n[Pillar 3] Fleet Scaling (${tabCounts.join(', ')} tabs) — ${label}`);

  const inst = kind === 'feather'
    ? await launchFeather({
        featherBin: binPath,
        initialUrls: [`${server.baseUrl}/tab/0`],
        noSandbox: opts.noSandbox,
        withControlPort: true,
      })
    : await launchChrome({
        chromeBin: binPath,
        initialUrl: `${server.baseUrl}/tab/0`,
        noSandbox: opts.noSandbox,
      });

  let ws = null;
  const points = [];
  let afterUnloadOthers = null;
  const tOpenStart = performance.now();

  try {
    ws = await connectCdp(inst.version.webSocketDebuggerUrl);
    const { targetId: initialTargetId } = await attachFirstPageTarget(ws, inst);
    await waitForTabReady(ws, initialTargetId);

    let currentTabs = 1;
    for (const targetCount of tabCounts) {
      const tStage = performance.now();
      while (currentTabs < targetCount) {
        const url = `${server.baseUrl}/tab/${currentTabs}`;
        const targetId = await createPageTarget(ws, inst, url);
        await waitForTabReady(ws, targetId);
        currentTabs++;
      }

      // Settle for 800ms before sampling full OS process-tree RAM
      await sleep(800);
      const openWallMs = round1(performance.now() - tStage);

      const rootPids = [inst.pid];
      for (const p of await getCdpProcessIds(ws)) {
        rootPids.push(p);
        inst.extraPids.add(p);
      }
      const mem = await sampler.measure(rootPids);
      for (const p of mem.pids) inst.extraPids.add(p);

      const pt = {
        tabs: targetCount,
        private_mb: mem.private_mb,
        rss_mb: mem.rss_mb,
        private_commit_mb: mem.private_commit_mb,
        processes: mem.processes,
        open_wall_ms: openWallMs,
      };
      points.push(pt);
      console.log(
        `  [${String(targetCount).padStart(2)} tab(s)] procs=${String(pt.processes).padStart(2)}  Private=${String(pt.private_mb).padStart(7)} MB  RSS=${String(pt.rss_mb).padStart(7)} MB  wall=${pt.open_wall_ms} ms`,
      );
    }

    // For Feather Browser v1.5.0 with >1 tab and control port active, also measure 1-click background tab unloading
    if (kind === 'feather' && inst.controlPort && currentTabs > 1) {
      try {
        const r = await fetch(`http://127.0.0.1:${inst.controlPort}/unload_others`, { method: 'POST' });
        if (r.ok) {
          await sleep(1200);
          const rootPids = [inst.pid, ...(await getCdpProcessIds(ws))];
          const mem = await sampler.measure(rootPids);
          afterUnloadOthers = {
            tabs: currentTabs,
            private_mb: mem.private_mb,
            rss_mb: mem.rss_mb,
            private_commit_mb: mem.private_commit_mb,
            processes: mem.processes,
          };
          console.log(
            `  [unloaded] procs=${String(mem.processes).padStart(2)}  Private=${String(mem.private_mb).padStart(7)} MB  RSS=${String(mem.rss_mb).padStart(7)} MB  (background tabs hibernated)`,
          );
        }
      } catch {}
    }
  } finally {
    if (ws) ws.close();
    await inst.cleanup();
  }

  const first = points[0];
  const last = points[points.length - 1];
  let marginalMbPerTab = null;
  if (points.length >= 2 && last.tabs > first.tabs) {
    marginalMbPerTab = round2((last.private_mb - first.private_mb) / (last.tabs - first.tabs));
  } else if (last && last.tabs > 0) {
    marginalMbPerTab = round2(last.private_mb / last.tabs);
  }
  const mbPerTabAtMax = last && last.tabs > 0 ? round2(last.private_mb / last.tabs) : null;

  let tabsPerGb = null;
  if (last && last.private_mb > 0) {
    if (marginalMbPerTab !== null && marginalMbPerTab > 0.05 && points.length >= 2) {
      const baseOverhead = Math.max(0, first.private_mb - first.tabs * marginalMbPerTab);
      tabsPerGb = Math.max(1, Math.floor((1024 - baseOverhead) / marginalMbPerTab));
    } else if (mbPerTabAtMax > 0) {
      tabsPerGb = Math.max(1, Math.floor(1024 / mbPerTabAtMax));
    }
  }

  return {
    points,
    after_unload_others: afterUnloadOthers,
    marginal_mb_per_tab: marginalMbPerTab,
    mb_per_tab_at_max: mbPerTabAtMax,
    tabs_per_gb_ram: tabsPerGb,
    total_wall_ms: round1(performance.now() - tOpenStart),
  };
}

// ---------------------------------------------------------------------------
// 9. Pillar 4 — Real-World Web Archetype Parity & Performance (5 archetypes)
// ---------------------------------------------------------------------------

const ARCHETYPES = [
  { id: 'tech_docs', label: 'Tech Docs Portal', waitExpr: null },
  { id: 'news_editorial', label: 'News Editorial', waitExpr: null },
  { id: 'ecommerce_catalog', label: 'E-Commerce Catalog', waitExpr: null },
  { id: 'spa_dashboard', label: 'SPA Analytics Dashboard', waitExpr: 'window.__spaHydrated === true' },
  { id: 'large_data_table', label: '500-Row Financial Table', waitExpr: null },
];

function tokenizeNormalizedText(text) {
  const tokens = String(text ?? '')
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, ' ')
    .trim()
    .split(/\s+/)
    .filter(Boolean);
  return new Set(tokens);
}

function jaccardSimilarityPct(textA, textB) {
  const setA = tokenizeNormalizedText(textA);
  const setB = tokenizeNormalizedText(textB);
  if (setA.size === 0 && setB.size === 0) return 100;
  if (setA.size === 0 || setB.size === 0) return 0;
  let inter = 0;
  for (const tok of setA) {
    if (setB.has(tok)) inter++;
  }
  const union = setA.size + setB.size - inter;
  return round1((inter / union) * 100);
}

async function runPillar4ForBrowser(kind, binPath, server, opts) {
  const label = kind === 'feather' ? 'Feather Browser v1.5.0' : 'Google Chrome';
  console.log(`\n[Pillar 4] Real-World Web Archetypes — ${label}`);
  const inst = kind === 'feather'
    ? await launchFeather({ featherBin: binPath, noSandbox: opts.noSandbox })
    : await launchChrome({ chromeBin: binPath, noSandbox: opts.noSandbox });

  let ws = null;
  const results = [];
  const rawTexts = {};

  try {
    ws = await connectCdp(inst.version.webSocketDebuggerUrl);
    const { sessionId } = await attachFirstPageTarget(ws, inst);
    await ws.send('Page.enable', {}, sessionId);
    await ws.send('Runtime.enable', {}, sessionId);

    for (const arch of ARCHETYPES) {
      const t0 = performance.now();
      await navigateAndWaitLoad(ws, sessionId, `${server.baseUrl}/archetype/${arch.id}`);
      if (arch.waitExpr) {
        const deadline = Date.now() + 8000;
        while (Date.now() < deadline) {
          const ok = await ws.evaluate(`Boolean(${arch.waitExpr})`, sessionId).catch(() => false);
          if (ok) break;
          await sleep(30);
        }
      }
      const loadMs = round1(performance.now() - t0);

      const extracted = await ws.evaluate(`(() => {
        const text = (document.body.innerText || document.body.textContent || '').replace(/\\s+/g, ' ').trim();
        const links = document.querySelectorAll('a[href]').length;
        return { text, chars: text.length, links };
      })()`, sessionId);

      const shot = await ws.send('Page.captureScreenshot', { format: 'png' }, sessionId);
      const pngBuf = shot?.data ? Buffer.from(shot.data, 'base64') : Buffer.alloc(0);
      const pngInfo = inspectPngBuffer(pngBuf);

      rawTexts[arch.id] = extracted?.text ?? '';
      const row = {
        id: arch.id,
        label: arch.label,
        load_ms: loadMs,
        extracted_chars: extracted?.chars ?? 0,
        extracted_links: extracted?.links ?? 0,
        text_parity_pct: kind === 'chrome' ? 100.0 : null,
        screenshot_valid: pngInfo.valid,
        screenshot_kb: round1(pngInfo.bytes / 1024),
        unique_colors: pngInfo.uniqueColors,
      };
      results.push(row);
      console.log(
        `  ${arch.id.padEnd(20)} load=${String(row.load_ms).padStart(6)} ms  chars=${String(row.extracted_chars).padStart(6)}  links=${String(row.extracted_links).padStart(3)}  png=${row.screenshot_valid ? 'OK' : 'BAD'} (${row.screenshot_kb} KB)`,
      );
    }
  } finally {
    if (ws) ws.close();
    await inst.cleanup();
  }

  return {
    archetypes: results,
    rawTexts,
    avg_load_ms: round1(results.reduce((s, r) => s + (r.load_ms ?? 0), 0) / Math.max(1, results.length)),
    screenshots_valid: results.filter((r) => r.screenshot_valid).length,
    total: results.length,
  };
}

// ---------------------------------------------------------------------------
// 10. MCP Server Smoke Test Integration (`smoke` + `smoke:compat`)
// ---------------------------------------------------------------------------

function execMcpScript(mcpDir, scriptRelPath, npmScriptName, featherBin) {
  const tsxCli = path.join(mcpDir, 'node_modules', 'tsx', 'dist', 'cli.mjs');
  const env = { ...process.env, FEATHER_BIN: featherBin };
  const t0 = performance.now();
  let res;
  if (fs.existsSync(tsxCli)) {
    res = spawnSync(process.execPath, [tsxCli, scriptRelPath], {
      cwd: mcpDir,
      env,
      encoding: 'utf8',
      timeout: 240000,
      windowsHide: true,
    });
  } else {
    const npmCmd = process.platform === 'win32' ? 'npm.cmd' : 'npm';
    res = spawnSync(npmCmd, ['run', npmScriptName], {
      cwd: mcpDir,
      env,
      encoding: 'utf8',
      timeout: 240000,
      shell: process.platform === 'win32',
      windowsHide: true,
    });
  }
  const durationMs = round1(performance.now() - t0);
  const combined = `${res.stdout ?? ''}\n${res.stderr ?? ''}`;
  const okLines = combined.match(/^\s*ok\s+\d+\s+-/gm) ?? [];
  const toolsMatch = /lists\s+(\d+)\s+tools/.exec(combined);
  const passedMatch = /(?:Smoke|Compat(?:ibility)?(?:\s+smoke)?)\s+test\s+passed\s*\((\d+)\s+checks?\)/i.exec(combined);

  const checksPassed = passedMatch ? Number(passedMatch[1]) : okLines.length;
  const passed = res.status === 0 && checksPassed > 0;
  const checksTotal = passed ? checksPassed : Math.max(checksPassed + 1, 1);

  return {
    ran: true,
    passed,
    exit_code: res.status,
    tools_count: toolsMatch ? Number(toolsMatch[1]) : null,
    checks_passed: checksPassed,
    checks_total: checksTotal,
    duration_ms: durationMs,
    error: passed ? null : combined.trim().split(/\r?\n/).slice(-8).join('\n'),
  };
}

function runMcpSmoke(featherBin) {
  const mcpDir = path.join(REPO_ROOT, 'mcp');
  const distEntry = path.join(mcpDir, 'dist', 'index.js');
  if (!fs.existsSync(distEntry)) {
    return { ran: false, reason: 'mcp/dist/index.js not built' };
  }
  console.log('\n[MCP Smoke] Running mcp/ smoke suite...');
  const mainSmoke = execMcpScript(mcpDir, 'scripts/smoke.ts', 'smoke', featherBin);
  const toolsCount = mainSmoke.tools_count ?? 46;
  console.log(
    `  MCP Smoke: ${mainSmoke.passed ? 'PASS' : 'FAIL'} (${toolsCount} tools, ${mainSmoke.checks_passed}/${mainSmoke.checks_total} checks, ${mainSmoke.duration_ms} ms)`,
  );

  let compat = { ran: false, reason: 'scripts/smoke-compat.ts not found' };
  if (fs.existsSync(path.join(mcpDir, 'scripts', 'smoke-compat.ts'))) {
    console.log('[MCP Smoke] Running mcp/ smoke:compat suite...');
    compat = execMcpScript(mcpDir, 'scripts/smoke-compat.ts', 'smoke:compat', featherBin);
    console.log(
      `  MCP Compat: ${compat.passed ? 'PASS' : 'FAIL'} (${compat.checks_passed}/${compat.checks_total} checks, ${compat.duration_ms} ms)`,
    );
  }

  let devtools = { ran: false, reason: 'scripts/smoke-devtools.ts not found' };
  if (fs.existsSync(path.join(mcpDir, 'scripts', 'smoke-devtools.ts'))) {
    console.log('[MCP Smoke] Running mcp/ smoke:devtools suite...');
    devtools = execMcpScript(mcpDir, 'scripts/smoke-devtools.ts', 'smoke:devtools', featherBin);
    console.log(
      `  MCP DevTools: ${devtools.passed ? 'PASS' : 'FAIL'} (${devtools.checks_passed}/${devtools.checks_total} checks, ${devtools.duration_ms} ms)`,
    );
  }

  return {
    ran: true,
    passed: mainSmoke.passed && (!compat.ran || compat.passed) && (!devtools.ran || devtools.passed),
    exit_code: mainSmoke.exit_code,
    tools_count: toolsCount,
    checks_passed: mainSmoke.checks_passed,
    checks_total: mainSmoke.checks_total,
    duration_ms: mainSmoke.duration_ms,
    error: mainSmoke.error,
    compat,
    devtools,
  };
}

// ---------------------------------------------------------------------------
// 11. Markdown Report Formatter
// ---------------------------------------------------------------------------

function buildMarkdownSummary(report) {
  const lines = [];
  const f = report.pillar1_capability.feather;
  const c = report.pillar1_capability.chrome;
  const hasChrome = Boolean(c);

  lines.push('# Feather Browser v1.5.0 — Benchmark & Verification Report');
  lines.push('');
  lines.push(`- **Timestamp:** ${report.timestamp}`);
  lines.push(`- **Platform:** \`${report.environment.platform}-${report.environment.arch}\` (Node ${report.environment.node_version}, ${report.environment.cpu_cores} cores, ${report.environment.total_ram_gb} GB RAM)`);
  lines.push(`- **Feather Browser v1.5.0:** \`${report.environment.feather_version ?? 'unknown'}\` (Binary size: **${report.binary_footprint.feather.total_mb} MB**)`);
  if (hasChrome) {
    lines.push(`- **Google Chrome:** \`${report.environment.chrome_version ?? 'unknown'}\` (Install footprint: **${report.binary_footprint.chrome?.total_mb ?? 'n/a'} MB**)`);
  } else {
    lines.push('- **Google Chrome:** Not detected (Feather-only run)');
  }
  lines.push('');

  lines.push('## Pillar 1 — Functional & Browser Capability Matrix');
  lines.push('');
  lines.push(hasChrome
    ? '| Suite | Feather Browser v1.5.0 | Google Chrome |'
    : '| Suite | Feather Browser v1.5.0 |');
  lines.push(hasChrome ? '|---|---:|---:|' : '|---|---:|');
  lines.push(hasChrome
    ? `| Web Platform | ${f.web_platform.passed}/${f.web_platform.total} | ${c.web_platform.passed}/${c.web_platform.total} |`
    : `| Web Platform | ${f.web_platform.passed}/${f.web_platform.total} |`);
  lines.push(hasChrome
    ? `| Chromium CDP v1.5 Parity | ${f.cdp_v15.passed}/${f.cdp_v15.total} | ${c.cdp_v15.passed}/${c.cdp_v15.total} |`
    : `| Chromium CDP v1.5 Parity | ${f.cdp_v15.passed}/${f.cdp_v15.total} |`);
  lines.push(hasChrome
    ? `| **Total** | **${f.total_passed}/${f.total_checks}** | **${c.total_passed}/${c.total_checks}** |`
    : `| **Total** | **${f.total_passed}/${f.total_checks}** |`);
  lines.push('');

  const lf = report.pillar2_latency.feather;
  const lc = report.pillar2_latency.chrome;
  lines.push(`## Pillar 2 — AI Agent Latency & Cold Start (median of ${report.pillar2_latency.runs} runs)`);
  lines.push('');
  const latRows = [
    ['Cold Start (CDP Ready)', 'cold_start_cdp_ready_ms'],
    ['Cold Start (First Page Ready)', 'cold_start_first_page_ms'],
    ['7-Step AI Agent E2E Workflow', 'agent_e2e_workflow_ms'],
    ['Navigate (warm)', 'op_navigate_ms'],
    ['DOM Extract', 'op_dom_extract_ms'],
    ['Screenshot PNG', 'op_screenshot_ms'],
    ['PDF Export', 'op_pdf_export_ms'],
    ['Fetch Intercept Mock', 'op_fetch_mock_ms'],
  ];
  lines.push(lc ? '| Metric | Feather v1.5.0 (ms) | Google Chrome (ms) | Ratio |' : '| Metric | Feather v1.5.0 (ms) |');
  lines.push(lc ? '|---|---:|---:|---:|' : '|---|---:|');
  for (const [label, key] of latRows) {
    if (lc) {
      const ratio = lf[key] > 0 && lc[key] > 0 ? `${round2(lc[key] / lf[key])}x` : 'n/a';
      lines.push(`| ${label} | ${lf[key]} | ${lc[key]} | ${ratio} |`);
    } else {
      lines.push(`| ${label} | ${lf[key]} |`);
    }
  }
  lines.push('');

  const sf = report.pillar3_fleet_scaling.feather;
  const sc = report.pillar3_fleet_scaling.chrome;
  lines.push('## Pillar 3 — Fleet Density & Horizontal Tab Scaling');
  lines.push('');
  if (sc) {
    lines.push('| Tabs | Feather Procs | Feather Private (MB) | Chrome Procs | Chrome Private (MB) | RAM Savings |');
    lines.push('|---:|---:|---:|---:|---:|---:|');
    for (let i = 0; i < sf.points.length; i++) {
      const fp = sf.points[i];
      const cp = sc.points[i];
      const ratio = fp.private_mb > 0 ? `${round2(cp.private_mb / fp.private_mb)}x` : 'n/a';
      lines.push(`| ${fp.tabs} | ${fp.processes} | ${fp.private_mb} | ${cp.processes} | ${cp.private_mb} | **${ratio}** |`);
    }
    if (sf.after_unload_others) {
      const u = sf.after_unload_others;
      const cMax = sc.points[sc.points.length - 1];
      const uRatio = u.private_mb > 0 ? `${round2(cMax.private_mb / u.private_mb)}x` : 'n/a';
      lines.push(`| ${u.tabs} (Unloaded BG) | ${u.processes} | ${u.private_mb} | ${cMax.processes} | ${cMax.private_mb} | **${uRatio}** |`);
    }
    lines.push('');
    lines.push(`- **Marginal MB/tab:** Feather \`${sf.marginal_mb_per_tab} MB\` vs Chrome \`${sc.marginal_mb_per_tab} MB\``);
    lines.push(`- **Estimated Tabs per 1 GB RAM:** Feather **${sf.tabs_per_gb_ram}** vs Chrome **${sc.tabs_per_gb_ram}**`);
  } else {
    lines.push('| Tabs | Feather Procs | Feather Private (MB) | Feather RSS (MB) |');
    lines.push('|---:|---:|---:|---:|');
    for (const fp of sf.points) {
      lines.push(`| ${fp.tabs} | ${fp.processes} | ${fp.private_mb} | ${fp.rss_mb} |`);
    }
    lines.push('');
    lines.push(`- **Marginal MB/tab:** \`${sf.marginal_mb_per_tab} MB\` | **Estimated Tabs/GB:** **${sf.tabs_per_gb_ram}**`);
  }
  lines.push('');

  const af = report.pillar4_archetypes.feather;
  const ac = report.pillar4_archetypes.chrome;
  lines.push('## Pillar 4 — Real-World Web Archetype Parity & Performance');
  lines.push('');
  lines.push(ac
    ? '| Archetype | Feather Load (ms) | Chrome Load (ms) | Text Parity | Feather PNG |'
    : '| Archetype | Feather Load (ms) | Extracted Chars | Links | Feather PNG |');
  lines.push(ac ? '|---|---:|---:|---:|:---:|' : '|---|---:|---:|---:|:---:|');
  for (let i = 0; i < af.archetypes.length; i++) {
    const a = af.archetypes[i];
    if (ac) {
      const ca = ac.archetypes[i];
      lines.push(`| ${a.label} | ${a.load_ms} | ${ca.load_ms} | ${a.text_parity_pct ?? 'n/a'}% | ${a.screenshot_valid ? `PASS (${a.screenshot_kb} KB)` : 'FAIL'} |`);
    } else {
      lines.push(`| ${a.label} | ${a.load_ms} | ${a.extracted_chars} | ${a.extracted_links} | ${a.screenshot_valid ? `PASS (${a.screenshot_kb} KB)` : 'FAIL'} |`);
    }
  }
  lines.push('');

  if (report.mcp_smoke?.ran) {
    lines.push('## MCP Server Verification');
    lines.push('');
    lines.push(`- **Core Smoke:** ${report.mcp_smoke.passed ? 'PASS' : 'FAIL'} (${report.mcp_smoke.tools_count} tools, ${report.mcp_smoke.checks_passed}/${report.mcp_smoke.checks_total} checks in ${report.mcp_smoke.duration_ms} ms)`);
    if (report.mcp_smoke.compat?.ran) {
      const cm = report.mcp_smoke.compat;
      lines.push(`- **Playwright Compat Smoke:** ${cm.passed ? 'PASS' : 'FAIL'} (${cm.checks_passed}/${cm.checks_total} checks in ${cm.duration_ms} ms)`);
    }
    lines.push('');
  }

  return lines.join('\n') + '\n';
}

// ---------------------------------------------------------------------------
// 12. Main Entrypoint
// ---------------------------------------------------------------------------

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  if (opts.help) {
    console.log(
      'Usage: node tools/benchmark-suite.mjs [--out <json>] [--md <md>] [--feather-bin <path>] [--chrome-bin <path>] [--tabs 1,5,10,25] [--runs 3] [--skip-mcp] [--no-sandbox]',
    );
    return;
  }

  const featherBin = detectFeatherBin(opts.featherBin);
  if (!featherBin) {
    console.error('ERROR: Feather binary not found. Build with `cargo build --release` or pass --feather-bin <path>.');
    process.exit(2);
  }
  const chromeBin = detectChromeBin(opts.chromeBin);
  if (!chromeBin) {
    console.warn('WARN: Google Chrome / Chromium not found; running Feather-only benchmark (chrome: null).');
  }

  const binaryFootprint = measureBinaryFootprint(featherBin, chromeBin);
  const server = await startFixtureServer();
  const sampler = await ProcessTreeSampler.create();

  try {
    console.log('=== Feather Browser v1.5.0 Comprehensive Benchmark Suite ===');
    console.log(`  Feather binary : ${featherBin} (${binaryFootprint.feather.total_mb} MB)`);
    console.log(`  Chrome binary  : ${chromeBin ?? 'not found (Feather-only)'}${binaryFootprint.chrome ? ` (${binaryFootprint.chrome.total_mb} MB install)` : ''}`);
    console.log(`  Fixture server : ${server.baseUrl} (+ ${server.wsUrl})`);
    console.log(`  Tabs / Runs    : [${opts.tabs.join(', ')}] / ${opts.runs} run(s)`);

    // Pillar 1
    const p1Feather = await runPillar1ForBrowser('feather', featherBin, server, opts);
    const p1Chrome = chromeBin ? await runPillar1ForBrowser('chrome', chromeBin, server, opts) : null;

    // Pillar 2
    const p2Feather = await runPillar2ForBrowser('feather', featherBin, server, opts);
    const p2Chrome = chromeBin ? await runPillar2ForBrowser('chrome', chromeBin, server, opts) : null;

    // Pillar 3
    const p3Feather = await runPillar3ForBrowser('feather', featherBin, server, sampler, opts);
    const p3Chrome = chromeBin ? await runPillar3ForBrowser('chrome', chromeBin, server, sampler, opts) : null;

    let p3Comparison = null;
    if (p3Chrome) {
      const ramSavingsByTabs = {};
      for (let i = 0; i < p3Feather.points.length; i++) {
        const fp = p3Feather.points[i];
        const cp = p3Chrome.points[i];
        ramSavingsByTabs[String(fp.tabs)] = fp.private_mb > 0 ? round2(cp.private_mb / fp.private_mb) : null;
      }
      const fMax = p3Feather.points[p3Feather.points.length - 1];
      const cMax = p3Chrome.points[p3Chrome.points.length - 1];
      p3Comparison = {
        ram_savings_by_tabs: ramSavingsByTabs,
        max_tabs_ram_ratio: fMax.private_mb > 0 ? round2(cMax.private_mb / fMax.private_mb) : null,
        unloaded_bg_ram_ratio:
          p3Feather.after_unload_others?.private_mb > 0
            ? round2(cMax.private_mb / p3Feather.after_unload_others.private_mb)
            : null,
        binary_footprint_ratio:
          binaryFootprint.feather.total_mb > 0 && binaryFootprint.chrome?.total_mb
            ? round2(binaryFootprint.chrome.total_mb / binaryFootprint.feather.total_mb)
            : null,
      };
    }

    // Pillar 4
    const p4FeatherRaw = await runPillar4ForBrowser('feather', featherBin, server, opts);
    const p4ChromeRaw = chromeBin ? await runPillar4ForBrowser('chrome', chromeBin, server, opts) : null;

    if (p4ChromeRaw) {
      for (const row of p4FeatherRaw.archetypes) {
        row.text_parity_pct = jaccardSimilarityPct(p4FeatherRaw.rawTexts[row.id], p4ChromeRaw.rawTexts[row.id]);
      }
      p4FeatherRaw.avg_text_parity_pct = round1(
        p4FeatherRaw.archetypes.reduce((s, r) => s + (r.text_parity_pct ?? 0), 0) / p4FeatherRaw.archetypes.length,
      );
      p4ChromeRaw.avg_text_parity_pct = 100.0;
    } else {
      p4FeatherRaw.avg_text_parity_pct = null;
    }
    delete p4FeatherRaw.rawTexts;
    if (p4ChromeRaw) delete p4ChromeRaw.rawTexts;

    // MCP Smoke (`smoke` + `smoke:compat`)
    const mcpSmoke = opts.skipMcp
      ? { ran: false, reason: 'skipped via --skip-mcp' }
      : runMcpSmoke(featherBin);

    const cpus = os.cpus();
    const report = {
      schema_version: '1.5.0',
      timestamp: new Date().toISOString(),
      config: {
        tabs: opts.tabs,
        runs: opts.runs,
        skip_mcp: opts.skipMcp,
        no_sandbox: opts.noSandbox,
      },
      environment: {
        platform: process.platform,
        arch: process.arch,
        os_release: os.release(),
        cpu_model: cpus[0]?.model ?? 'unknown',
        cpu_cores: cpus.length,
        total_ram_gb: round1(os.totalmem() / (1024 ** 3)),
        node_version: process.version,
        feather_bin: featherBin,
        feather_version: p1Feather.version,
        chrome_bin: chromeBin,
        chrome_version: p1Chrome?.version ?? null,
      },
      binary_footprint: binaryFootprint,
      pillar1_capability: {
        feather: p1Feather,
        chrome: p1Chrome,
      },
      pillar2_latency: {
        runs: opts.runs,
        feather: p2Feather,
        chrome: p2Chrome,
      },
      pillar3_fleet_scaling: {
        tabs: opts.tabs,
        feather: p3Feather,
        chrome: p3Chrome,
        comparison: p3Comparison,
      },
      pillar4_archetypes: {
        feather: p4FeatherRaw,
        chrome: p4ChromeRaw,
      },
      mcp_smoke: mcpSmoke,
    };

    await fs.promises.mkdir(path.dirname(opts.out), { recursive: true });
    await fs.promises.writeFile(opts.out, JSON.stringify(report, null, 2) + '\n', 'utf8');
    console.log(`\nJSON report saved to: ${opts.out}`);

    if (opts.md) {
      const md = buildMarkdownSummary(report);
      await fs.promises.mkdir(path.dirname(opts.md), { recursive: true });
      await fs.promises.writeFile(opts.md, md, 'utf8');
      console.log(`Markdown summary saved to: ${opts.md}`);
    }
  } finally {
    sampler.close();
    await server.close();
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
