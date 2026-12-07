#!/usr/bin/env node
// End-to-end live CDP feature verification + apples-to-apples 1/5/10-tab RAM benchmark
// for Feather's pure-Rust sandboxed engine (`feather.exe --engine feather --headless`)
// vs system Chromium (Chrome / Edge).
//
// Zero third-party dependencies: uses Node.js 22+ built-ins (`http`, `WebSocket`,
// `fetch`, `child_process`, `zlib`, `fs`, `os`, `path`).
//
// Usage:
//   node tools/engine-parity-bench.mjs                 # Run full verification + benchmark
//   node tools/engine-parity-bench.mjs --matrix-only   # Run CDP matrix + cdp-probe + Playwright probe
//   node tools/engine-parity-bench.mjs --bench         # Run 1/5/10-tab RAM benchmark only
//   node tools/engine-parity-bench.mjs --with-edge     # Also benchmark msedge.exe alongside chrome.exe
//   node tools/engine-parity-bench.mjs --out <file>    # Custom JSON report output path

import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import { createServer } from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { deflateSync } from 'node:zlib';

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, '..');

const argv = process.argv.slice(2);
const hasFlag = (flag) => argv.includes(flag);
const getArgValue = (flag, fallback) => {
  const idx = argv.indexOf(flag);
  return idx >= 0 && idx + 1 < argv.length ? argv[idx + 1] : fallback;
};

const runMatrix = !hasFlag('--bench');
const runBench = !hasFlag('--matrix-only');
const withEdge = hasFlag('--with-edge');
const outFile = path.resolve(
  getArgValue('--out', path.join(repoRoot, 'target', 'engine-parity-report.json')),
);
const featherExe = path.resolve(
  getArgValue('--feather-exe', path.join(repoRoot, 'target', 'release', 'feather.exe')),
);
const workerExe = path.join(repoRoot, 'engine', 'target', 'viewer', 'release', 'feather-viewer.exe');

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const toMiB = (bytes) => Number((bytes / (1024 * 1024)).toFixed(2));

// ---------------------------------------------------------------------------
// 1. Pure-Node deterministic RGBA PNG generator (zero external dependencies)
// ---------------------------------------------------------------------------

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) {
      c = (c & 1) ? (0xedb88320 ^ (c >>> 1)) : (c >>> 1);
    }
    table[n] = c >>> 0;
  }
  return table;
})();

function crc32(buf) {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i++) {
    c = CRC_TABLE[(c ^ buf[i]) & 0xff] ^ (c >>> 8);
  }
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

function createLogoPng(width = 64, height = 64) {
  const signature = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 6; // RGBA
  ihdr[10] = 0;
  ihdr[11] = 0;
  ihdr[12] = 0;

  const stride = 1 + width * 4;
  const raw = Buffer.alloc(stride * height);
  for (let y = 0; y < height; y++) {
    const rowOffset = y * stride;
    raw[rowOffset] = 0; // filter: None
    for (let x = 0; x < width; x++) {
      const px = rowOffset + 1 + x * 4;
      const checker = ((x >> 3) + (y >> 3)) & 1;
      raw[px] = checker ? 34 : 238;
      raw[px + 1] = checker ? 102 : 170;
      raw[px + 2] = checker ? 204 : 34;
      raw[px + 3] = 255;
    }
  }
  const idat = deflateSync(raw);
  return Buffer.concat([
    signature,
    pngChunk('IHDR', ihdr),
    pngChunk('IDAT', idat),
    pngChunk('IEND', Buffer.alloc(0)),
  ]);
}

// ---------------------------------------------------------------------------
// 2. Local Deterministic Multi-Asset HTTP Server (zero internet flake)
// ---------------------------------------------------------------------------

function buildRichPageHtml() {
  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>Feather Engine Parity Suite</title>
  <style>
    * { box-sizing: border-box; }
    html, body {
      margin: 0;
      padding: 12px;
      font-family: sans-serif;
      background: #f5f7fb;
      color: #1a2233;
    }
    #nav-bar {
      display: flex;
      justify-content: space-between;
      align-items: center;
      padding: 10px 14px;
      background: #1b365d;
      color: #ffffff;
      margin-bottom: 12px;
      width: 640px;
      height: 52px;
    }
    #next-link {
      display: inline-block;
      width: 180px;
      height: 36px;
      line-height: 36px;
      text-align: center;
      background: #f59e0b;
      color: #111827;
      font-weight: bold;
      text-decoration: none;
    }
    #grid-box {
      display: grid;
      grid-template-columns: 180px 180px;
      gap: 12px;
      width: 372px;
      padding: 8px;
      background: #dbeafe;
      margin-bottom: 12px;
    }
    .grid-cell {
      height: 48px;
      background: #2563eb;
      color: #ffffff;
      padding: 8px;
    }
    #flex-box {
      display: flex;
      justify-content: space-between;
      align-items: center;
      width: 372px;
      height: 76px;
      padding: 6px;
      background: #e0e7ff;
      margin-bottom: 12px;
    }
    #logo {
      width: 64px;
      height: 64px;
      image-rendering: pixelated;
      filter: brightness(1.08) contrast(1.05);
      clip-path: inset(2px round 6px);
    }
    #demo-form {
      margin: 8px 0;
    }
  </style>
</head>
<body>
  <header id="nav-bar">
    <span id="brand">Feather Parity Test</span>
    <a id="next-link" href="/next">Go To Next Page</a>
  </header>

  <section id="grid-box">
    <div class="grid-cell">Grid A</div>
    <div class="grid-cell">Grid B</div>
    <div class="grid-cell">Grid C</div>
    <div class="grid-cell">Grid D</div>
  </section>

  <section id="flex-box">
    <img id="logo" src="/logo.png" width="64" height="64" alt="logo">
    <svg id="inline-svg" width="80" height="48" viewBox="0 0 80 48" xmlns="http://www.w3.org/2000/svg">
      <rect x="2" y="2" width="76" height="44" rx="6" fill="#0f766e" />
      <circle cx="24" cy="24" r="12" fill="#facc15" />
      <circle cx="56" cy="24" r="12" fill="#f97316" />
    </svg>
    <canvas id="paint-canvas" width="120" height="60"></canvas>
  </section>

  <div id="dsd-host">
    <template shadowrootmode="open">
      <style>
        :host { display: block; padding: 8px; background: #eef6ff; border: 1px solid #93c5fd; }
        ::slotted(.badge) { color: #1d4ed8; font-weight: bold; }
      </style>
      <div class="shadow-wrap"><slot></slot></div>
    </template>
    <span class="badge">Slotted One</span>
    <span class="badge">Slotted Two</span>
  </div>

  <feather-card id="ce-demo" label="initial">Custom Element Content</feather-card>

  <form id="demo-form">
    <input id="email-input" type="email" required minlength="5" value="dev@feather.local">
    <button id="submit-btn" type="submit">Validate</button>
  </form>

  <!-- Tracker pixel that Feather's built-in blocklist must block before hitting network -->
  <img id="tracker-img" src="http://doubleclick.net/pixel.gif" width="1" height="1" alt="">

  <script>
    window.__ceLog = [];
    class FeatherCard extends HTMLElement {
      static get observedAttributes() { return ['label']; }
      connectedCallback() {
        window.__ceLog.push('connected:' + (this.getAttribute('label') || ''));
      }
      attributeChangedCallback(name, oldVal, newVal) {
        window.__ceLog.push('attr:' + name + ':' + String(oldVal) + '->' + String(newVal));
      }
    }
    customElements.define('feather-card', FeatherCard);

    // Draw on 2D canvas and encode JPEG data URL.
    const canvas = document.getElementById('paint-canvas');
    const ctx = canvas.getContext('2d');
    ctx.fillStyle = '#1e3a8a';
    ctx.fillRect(0, 0, 120, 60);
    ctx.fillStyle = '#f59e0b';
    ctx.fillRect(10, 10, 48, 40);
    ctx.fillStyle = '#10b981';
    ctx.fillRect(66, 14, 44, 32);
    window.__canvasJpeg = canvas.toDataURL('image/jpeg');

    // Async / Promise + fetch(/api/data) exercise inside sandboxed worker.
    window.__asyncResult = null;
    window.__apiResult = null;
    (async function () {
      const a = await Promise.resolve(21);
      const b = await Promise.resolve(21);
      window.__asyncResult = 'resolved:' + (a + b);
      try {
        const resp = await fetch('/api/data');
        const json = await resp.json();
        window.__apiResult = json;
      } catch (err) {
        window.__apiResult = { error: String(err) };
      }
    })();
  </script>
</body>
</html>`;
}

function buildNextPageHtml() {
  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>Next Target Page</title>
  <style>
    body { margin: 0; padding: 20px; font-family: sans-serif; background: #ecfdf5; color: #064e3b; }
  </style>
</head>
<body>
  <h1 id="next-heading">Arrived at /next</h1>
  <p id="next-status">Interactive CDP click navigation succeeded.</p>
</body>
</html>`;
}

function buildBenchTabHtml(tabIndex) {
  // ~103 DOM elements per tab: header + nav + 20 CSS Grid cards (4 elements each) + flex footer + form + SVG + img + canvas + ~10 KB JS state
  const cards = [];
  for (let i = 0; i < 20; i++) {
    const hue = (tabIndex * 36 + i * 17) % 360;
    cards.push(
      `<article class="card" data-idx="${i}">` +
      `<h3 class="card-title">Tab ${tabIndex} Card ${i}</h3>` +
      `<p class="card-body">Deterministic workload item #${i} on benchmark tab ${tabIndex}.</p>` +
      `<span class="pill" style="background:hsl(${hue},65%,45%)">Tag ${i}</span>` +
      `</article>`,
    );
  }
  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>Benchmark Tab ${tabIndex}</title>
  <style>
    * { box-sizing: border-box; }
    body { margin: 0; padding: 12px; font-family: sans-serif; background: #f8fafc; color: #0f172a; }
    .top { display: flex; justify-content: space-between; align-items: center; padding: 8px 12px; background: #1e293b; color: #f8fafc; margin-bottom: 10px; }
    .grid { display: grid; grid-template-columns: repeat(4, 1fr); gap: 8px; margin-bottom: 10px; }
    .card { background: #ffffff; border: 1px solid #cbd5e1; padding: 8px; border-radius: 4px; }
    .card-title { margin: 0 0 4px 0; font-size: 13px; }
    .card-body { margin: 0 0 6px 0; font-size: 11px; color: #475569; }
    .pill { display: inline-block; padding: 2px 6px; font-size: 10px; color: #fff; border-radius: 3px; }
    .foot { display: flex; gap: 12px; align-items: center; padding: 8px; background: #e2e8f0; }
  </style>
</head>
<body>
  <header class="top">
    <strong>Benchmark Tab ${tabIndex}</strong>
    <nav class="nav">
      <a href="/tab/${(tabIndex + 1) % 10}">Next</a>
      <a href="/tab/${(tabIndex + 9) % 10}">Prev</a>
      <span class="meta">Nodes ~100</span>
    </nav>
  </header>
  <main class="grid">
    ${cards.join('\n    ')}
  </main>
  <footer class="foot">
    <img src="/logo.png?tab=${tabIndex}" width="64" height="64" alt="logo">
    <svg width="64" height="40" viewBox="0 0 64 40" xmlns="http://www.w3.org/2000/svg">
      <rect x="2" y="2" width="60" height="36" rx="4" fill="#0ea5e9" />
      <circle cx="32" cy="20" r="10" fill="#fde047" />
    </svg>
    <canvas id="bench-canvas" width="160" height="64"></canvas>
    <form class="mini-form">
      <input type="text" value="tab-${tabIndex}-input">
      <button type="button">Action</button>
    </form>
  </footer>
  <script>
    (function () {
      const c = document.getElementById('bench-canvas');
      const g = c.getContext('2d');
      g.fillStyle = '#0f172a';
      g.fillRect(0, 0, 160, 64);
      g.fillStyle = '#38bdf8';
      g.fillRect(8 + (${tabIndex} * 4), 10, 52, 44);
      g.fillStyle = '#f59e0b';
      g.fillRect(88, 16, 56, 32);

      // Allocate ~10 KB of live JS state per tab.
      const records = [];
      for (let i = 0; i < 64; i++) {
        records.push({
          id: 'tab-${tabIndex}-rec-' + i,
          score: (i * 37 + ${tabIndex}) % 1000,
          payload: 'x'.repeat(120) + '-' + ${tabIndex} + '-' + i,
        });
      }
      window.__tabState = {
        tabIndex: ${tabIndex},
        records,
        serializedBytes: JSON.stringify(records).length,
        nodeCount: document.getElementsByTagName('*').length,
      };
      window.__tabReady = true;
    })();
  </script>
</body>
</html>`;
}

async function startTestServer() {
  const logoPng = createLogoPng(64, 64);
  const richHtml = buildRichPageHtml();
  const nextHtml = buildNextPageHtml();
  const tabPages = Array.from({ length: 10 }, (_, i) => buildBenchTabHtml(i));
  const requestLog = [];

  const server = createServer((req, res) => {
    const urlPath = (req.url ?? '/').split('?')[0];
    requestLog.push(req.url ?? '/');

    if (urlPath === '/' || urlPath === '/index.html') {
      res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
      res.end(richHtml);
      return;
    }
    if (urlPath === '/next') {
      res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
      res.end(nextHtml);
      return;
    }
    if (urlPath === '/logo.png') {
      res.writeHead(200, { 'Content-Type': 'image/png', 'Cache-Control': 'no-store' });
      res.end(logoPng);
      return;
    }
    if (urlPath === '/api/data') {
      const body = JSON.stringify({ ok: true, engine: 'feather-local-server', items: [1, 2, 3], date: '2026-12-07' });
      res.writeHead(200, { 'Content-Type': 'application/json; charset=utf-8', 'Cache-Control': 'no-store' });
      res.end(body);
      return;
    }
    const tabMatch = /^\/tab\/(\d+)$/.exec(urlPath);
    if (tabMatch) {
      const idx = Number(tabMatch[1]);
      if (idx >= 0 && idx < tabPages.length) {
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
        res.end(tabPages[idx]);
        return;
      }
    }
    res.writeHead(404, { 'Content-Type': 'text/plain' });
    res.end('Not found');
  });

  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const { port } = server.address();
  return {
    baseUrl: `http://127.0.0.1:${port}`,
    port,
    requestLog,
    close: () =>
      new Promise((resolve) => {
        server.closeAllConnections?.();
        server.close(() => resolve());
      }),
  };
}

// ---------------------------------------------------------------------------
// 3. Zero-Dependency RFC 6455 CDP Client (Node built-in WebSocket)
// ---------------------------------------------------------------------------

function connectCdp(wsUrl, connectTimeoutMs = 10000) {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(wsUrl);
    const pending = new Map();
    const events = [];
    const eventListeners = new Set();
    let nextId = 0;
    let settled = false;

    const timer = setTimeout(() => {
      if (!settled) {
        settled = true;
        try { ws.close(); } catch {}
        reject(new Error(`Timed out connecting to CDP WebSocket: ${wsUrl}`));
      }
    }, connectTimeoutMs);

    ws.onerror = (ev) => {
      if (!settled) {
        settled = true;
        clearTimeout(timer);
        reject(new Error(`WebSocket error connecting to ${wsUrl}: ${ev?.message ?? 'connection failed'}`));
      }
    };

    ws.onclose = () => {
      for (const [, waiter] of pending) {
        clearTimeout(waiter.timer);
        waiter.reject(new Error('CDP WebSocket closed before response arrived'));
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
        const waiter = pending.get(data.id);
        if (waiter) {
          pending.delete(data.id);
          clearTimeout(waiter.timer);
          if (data.error) {
            const err = new Error(`CDP error (${data.error.code ?? ''}): ${data.error.message}`);
            err.cdpError = data.error;
            waiter.reject(err);
          } else {
            waiter.resolve(data.result ?? {});
          }
        }
        return;
      }
      events.push(data);
      for (const fn of [...eventListeners]) fn(data);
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
        send(method, params = {}, sessionId = undefined, timeoutMs = 15000) {
          const id = ++nextId;
          const payload = { id, method, params };
          if (sessionId) payload.sessionId = sessionId;
          return new Promise((res, rej) => {
            const t = setTimeout(() => {
              pending.delete(id);
              rej(new Error(`CDP timeout after ${timeoutMs}ms for ${method}`));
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
            const onEvent = (ev) => {
              if (matches(ev)) {
                clearTimeout(t);
                eventListeners.delete(onEvent);
                res(ev);
              }
            };
            const t = setTimeout(() => {
              eventListeners.delete(onEvent);
              rej(new Error(`Timed out waiting for CDP event ${method}`));
            }, timeoutMs);
            eventListeners.add(onEvent);
          });
        },
        async evaluate(expression, sessionId = undefined) {
          const reply = await this.send(
            'Runtime.evaluate',
            { expression, returnByValue: true, awaitPromise: true },
            sessionId,
          );
          if (reply.exceptionDetails) {
            throw new Error(
              reply.exceptionDetails.exception?.description ??
                reply.exceptionDetails.text ??
                'Runtime.evaluate threw',
            );
          }
          return reply.result?.value;
        },
      });
    };
  });
}

// ---------------------------------------------------------------------------
// 4. Exact Win32 Process-Tree Memory Sampler (PROCESS_MEMORY_COUNTERS_EX2)
//    Measures identical metrics to Feather's native/memstat.cpp:
//      - Private Working Set (PrivateWorkingSetSize)
//      - Private Commit      (PrivateUsage)
//      - Total Working Set   (WorkingSetSize)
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
        public bool usedEx2;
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
                            workingSet = pmc2.WorkingSetSize.ToUInt64(),
                            usedEx2 = true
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
                                workingSet = pmc1.WorkingSetSize.ToUInt64(),
                                usedEx2 = false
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
    $pws = [uint64]0
    $pc = [uint64]0
    $ws = [uint64]0
    foreach ($r in $rows) {
        $pws += $r.privateWorkingSet
        $pc += $r.privateCommit
        $ws += $r.workingSet
    }
    $out = @{
        processCount = $rows.Count
        privateWorkingSetBytes = $pws
        privateCommitBytes = $pc
        workingSetBytes = $ws
        processes = @($rows)
    }
    [Console]::Out.WriteLine(($out | ConvertTo-Json -Compress -Depth 4))
    [Console]::Out.Flush()
}
`;

class Win32MemSampler {
  constructor(proc) {
    this.proc = proc;
    this.buffer = '';
    this.waiters = [];
    proc.stdout.on('data', (chunk) => {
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
    proc.on('exit', (code) => {
      while (this.waiters.length) {
        this.waiters.shift().reject(new Error(`Win32MemSampler exited early (code=${code})`));
      }
    });
  }

  static async create() {
    const encoded = Buffer.from(WIN32_MEM_SAMPLER_PS, 'utf16le').toString('base64');
    const proc = spawn('powershell.exe', ['-NoProfile', '-NonInteractive', '-EncodedCommand', encoded], {
      stdio: ['pipe', 'pipe', 'pipe'],
    });
    let stderr = '';
    proc.stderr.on('data', (d) => { stderr += d.toString('utf8'); });
    const sampler = new Win32MemSampler(proc);
    const ready = await sampler.readLine(15000).catch((err) => {
      try { proc.kill(); } catch {}
      throw new Error(`Win32MemSampler failed to initialize: ${err.message}\n${stderr}`);
    });
    if (ready !== 'READY') {
      try { proc.kill(); } catch {}
      throw new Error(`Unexpected Win32MemSampler handshake: ${ready}\n${stderr}`);
    }
    return sampler;
  }

  readLine(timeoutMs = 10000) {
    return new Promise((resolve, reject) => {
      const t = setTimeout(() => {
        const idx = this.waiters.findIndex((w) => w.resolve === wrappedResolve);
        if (idx >= 0) this.waiters.splice(idx, 1);
        reject(new Error('Win32MemSampler timed out waiting for output'));
      }, timeoutMs);
      const wrappedResolve = (val) => {
        clearTimeout(t);
        resolve(val);
      };
      const wrappedReject = (err) => {
        clearTimeout(t);
        reject(err);
      };
      this.waiters.push({ resolve: wrappedResolve, reject: wrappedReject });
    });
  }

  async measure(rootPids) {
    const clean = [...new Set(rootPids.filter((p) => Number.isInteger(p) && p > 0))];
    if (clean.length === 0) {
      return {
        processCount: 0,
        privateWorkingSetBytes: 0,
        privateCommitBytes: 0,
        workingSetBytes: 0,
        privateWorkingSetMiB: 0,
        privateCommitMiB: 0,
        workingSetMiB: 0,
        processes: [],
      };
    }
    const linePromise = this.readLine(10000);
    this.proc.stdin.write(clean.join(',') + '\n');
    const raw = await linePromise;
    const parsed = JSON.parse(raw);
    return {
      processCount: parsed.processCount,
      privateWorkingSetBytes: parsed.privateWorkingSetBytes,
      privateCommitBytes: parsed.privateCommitBytes,
      workingSetBytes: parsed.workingSetBytes,
      privateWorkingSetMiB: toMiB(parsed.privateWorkingSetBytes),
      privateCommitMiB: toMiB(parsed.privateCommitBytes),
      workingSetMiB: toMiB(parsed.workingSetBytes),
      processes: Array.isArray(parsed.processes) ? parsed.processes : [],
    };
  }

  close() {
    try { this.proc.stdin.write('QUIT\n'); } catch {}
    try { this.proc.stdin.end(); } catch {}
    if (this.proc.pid && this.proc.exitCode === null) {
      spawnSync('taskkill', ['/pid', String(this.proc.pid), '/T', '/F'], { stdio: 'ignore' });
    }
  }
}

function listFeatherProcesses() {
  const res = spawnSync(
    'powershell.exe',
    [
      '-NoProfile',
      '-Command',
      '@(Get-Process -Name feather,feather-viewer -ErrorAction SilentlyContinue | Select-Object Name,Id) | ConvertTo-Json -Compress',
    ],
    { encoding: 'utf8' },
  );
  const text = (res.stdout ?? '').trim();
  if (!text) return [];
  try {
    const parsed = JSON.parse(text);
    return Array.isArray(parsed) ? parsed : [parsed];
  } catch {
    return [];
  }
}

function killProcessTree(pid) {
  if (!pid) return;
  spawnSync('taskkill', ['/pid', String(pid), '/T', '/F'], { stdio: 'ignore' });
}

function waitForExit(proc, timeoutMs = 8000) {
  if (proc.exitCode !== null) return Promise.resolve({ exited: true, code: proc.exitCode });
  return new Promise((resolve) => {
    const timer = setTimeout(() => resolve({ exited: false, code: null }), timeoutMs);
    proc.once('exit', (code) => {
      clearTimeout(timer);
      resolve({ exited: true, code });
    });
  });
}

// ---------------------------------------------------------------------------
// 5. Browser Launchers (Feather Rust Engine & Chrome / Edge)
// ---------------------------------------------------------------------------

async function launchFeatherHeadless({ initialUrls = [], blockTrackers = true } = {}) {
  const dataDir = await fs.promises.mkdtemp(path.join(os.tmpdir(), 'feather-bench-'));
  await fs.promises.writeFile(
    path.join(dataDir, 'config.json'),
    JSON.stringify({
      engine: 'feather',
      restore_session: false,
      block_trackers: blockTrackers,
      suspend_after_secs: 99999,
      discard_after_secs: 0,
      memory_budget_mb: 0,
    }),
  );

  const args = [
    '--engine', 'feather',
    '--headless',
    '--remote-debugging-port', '0',
    '--remote-allow-origins', '*',
    ...initialUrls,
  ];
  const proc = spawn(featherExe, args, {
    env: { ...process.env, FEATHER_DATA_DIR: dataDir },
    stdio: ['ignore', 'pipe', 'pipe'],
  });

  let stdout = '';
  let stderr = '';
  const port = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      reject(new Error(`Feather did not announce CDP port within 15s.\nstdout=${stdout}\nstderr=${stderr}`));
    }, 15000);
    proc.stdout.on('data', (chunk) => {
      stdout += chunk.toString('utf8');
      const m = /http:\/\/127\.0\.0\.1:(\d+)\/json\/version/.exec(stdout);
      if (m) {
        clearTimeout(timer);
        resolve(Number(m[1]));
      }
    });
    proc.stderr.on('data', (chunk) => {
      stderr += chunk.toString('utf8');
    });
    proc.once('exit', (code) => {
      clearTimeout(timer);
      reject(new Error(`Feather exited prematurely (code=${code}).\nstdout=${stdout}\nstderr=${stderr}`));
    });
  }).catch((err) => {
    killProcessTree(proc.pid);
    fs.rmSync(dataDir, { recursive: true, force: true });
    throw err;
  });

  const baseUrl = `http://127.0.0.1:${port}`;
  let version = null;
  for (let i = 0; i < 40; i++) {
    try {
      const r = await fetch(`${baseUrl}/json/version`);
      if (r.ok) {
        version = await r.json();
        break;
      }
    } catch {}
    await sleep(100);
  }
  if (!version) {
    killProcessTree(proc.pid);
    fs.rmSync(dataDir, { recursive: true, force: true });
    throw new Error(`Feather CDP endpoint ${baseUrl}/json/version did not respond`);
  }

  return {
    name: 'Feather (Rust Engine)',
    proc,
    pid: proc.pid,
    port,
    baseUrl,
    version,
    dataDir,
    async cleanup() {
      killProcessTree(proc.pid);
      await waitForExit(proc, 3000);
      await fs.promises.rm(dataDir, { recursive: true, force: true, maxRetries: 10, retryDelay: 150 }).catch(() => {});
    },
  };
}

function findInstalledChromiumBrowsers() {
  const candidates = [
    { id: 'chrome', name: 'Google Chrome', paths: ['C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe', 'C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe'] },
    { id: 'edge', name: 'Microsoft Edge', paths: ['C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe', 'C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe'] },
  ];
  const found = [];
  for (const c of candidates) {
    const exe = c.paths.find((p) => fs.existsSync(p));
    if (exe) {
      const verRes = spawnSync(
        'powershell.exe',
        ['-NoProfile', '-Command', `(Get-Item -LiteralPath '${exe}').VersionInfo.ProductVersion`],
        { encoding: 'utf8' },
      );
      found.push({ id: c.id, name: c.name, exe, productVersion: (verRes.stdout ?? '').trim() });
    }
  }
  return found;
}

async function launchChromiumHeadless(browserInfo, initialUrl) {
  const userDataDir = await fs.promises.mkdtemp(path.join(os.tmpdir(), `chromium-bench-${browserInfo.id}-`));
  const args = [
    '--headless=new',
    '--remote-debugging-port=0',
    `--user-data-dir=${userDataDir}`,
    '--no-first-run',
    '--no-default-browser-check',
    '--disable-background-networking',
    '--disable-sync',
    '--disable-extensions',
    '--window-size=1024,768',
    initialUrl,
  ];
  const proc = spawn(browserInfo.exe, args, {
    stdio: ['ignore', 'pipe', 'pipe'],
  });

  let stderr = '';
  let port = null;
  const activePortFile = path.join(userDataDir, 'DevToolsActivePort');

  try {
    port = await new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        reject(new Error(`${browserInfo.name} did not announce DevTools port within 20s.\nstderr=${stderr.slice(0, 600)}`));
      }, 20000);

      const pollFile = setInterval(() => {
        if (fs.existsSync(activePortFile)) {
          try {
            const firstLine = fs.readFileSync(activePortFile, 'utf8').split(/\r?\n/)[0].trim();
            const p = Number(firstLine);
            if (p > 0) {
              clearTimeout(timer);
              clearInterval(pollFile);
              resolve(p);
            }
          } catch {}
        }
      }, 100);

      proc.stderr.on('data', (chunk) => {
        stderr += chunk.toString('utf8');
        const m = /DevTools listening on ws:\/\/127\.0\.0\.1:(\d+)\//.exec(stderr);
        if (m) {
          clearTimeout(timer);
          clearInterval(pollFile);
          resolve(Number(m[1]));
        }
      });

      proc.once('exit', (code) => {
        clearTimeout(timer);
        clearInterval(pollFile);
        reject(new Error(`${browserInfo.name} exited early (code=${code}).\nstderr=${stderr.slice(0, 600)}`));
      });
    });

    const baseUrl = `http://127.0.0.1:${port}`;
    let version = null;
    for (let i = 0; i < 60; i++) {
      try {
        const r = await fetch(`${baseUrl}/json/version`);
        if (r.ok) {
          version = await r.json();
          break;
        }
      } catch {}
      await sleep(100);
    }
    if (!version) throw new Error(`${browserInfo.name} /json/version did not respond on port ${port}`);

    return {
      name: `${browserInfo.name} ${browserInfo.productVersion}`,
      id: browserInfo.id,
      exe: browserInfo.exe,
      productVersion: browserInfo.productVersion,
      proc,
      pid: proc.pid,
      port,
      baseUrl,
      version,
      userDataDir,
      async cleanup() {
        killProcessTree(proc.pid);
        await waitForExit(proc, 4000);
        await fs.promises.rm(userDataDir, { recursive: true, force: true, maxRetries: 15, retryDelay: 200 }).catch(() => {});
      },
    };
  } catch (err) {
    killProcessTree(proc.pid);
    await fs.promises.rm(userDataDir, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 }).catch(() => {});
    throw err;
  }
}

// ---------------------------------------------------------------------------
// 6. Part 2A: Live CDP Feature Matrix against `feather.exe --engine feather`
// ---------------------------------------------------------------------------

async function runLiveCdpFeatureMatrix(server, sampler) {
  console.log('\n=== Part 2A: Live CDP Feature Matrix (feather.exe --engine feather --headless) ===');
  const checks = [];
  async function runCheck(id, fn) {
    const t0 = performance.now();
    try {
      const detail = await fn();
      const ms = Number((performance.now() - t0).toFixed(1));
      checks.push({ id, ok: true, ms, detail });
      const text = typeof detail === 'string' ? detail : JSON.stringify(detail);
      console.log(`  PASS  ${id.padEnd(36)} (${String(ms).padStart(6)} ms)  ${text.slice(0, 140)}`);
    } catch (err) {
      const ms = Number((performance.now() - t0).toFixed(1));
      const error = String(err?.message ?? err);
      checks.push({ id, ok: false, ms, error });
      console.log(`  FAIL  ${id.padEnd(36)} (${String(ms).padStart(6)} ms)  ${error.slice(0, 180)}`);
    }
  }

  const inst = await launchFeatherHeadless({ blockTrackers: true });
  let browserWs = null;
  let sessionId = null;

  try {
    await runCheck('discovery.json_version', async () => {
      const v = inst.version;
      if (!v.Browser || !v['Protocol-Version'] || !v.webSocketDebuggerUrl) {
        throw new Error(`Incomplete /json/version: ${JSON.stringify(v)}`);
      }
      return `${v.Browser}, CDP ${v['Protocol-Version']}, port ${inst.port}`;
    });

    await runCheck('discovery.list_toolbar_isolated_128bit', async () => {
      const targets = await (await fetch(`${inst.baseUrl}/json/list`)).json();
      if (!Array.isArray(targets) || targets.length === 0) {
        throw new Error('Expected at least 1 content target in /json/list');
      }
      for (const t of targets) {
        if (!/^[0-9a-fA-F]{32}$/.test(t.id)) {
          throw new Error(`Target ID is not 128-bit hex: ${t.id}`);
        }
        if (t.type !== 'page') {
          throw new Error(`Unexpected target type exposed: ${t.type}`);
        }
        const pageWs = await connectCdp(t.webSocketDebuggerUrl);
        try {
          const isToolbar = await pageWs.evaluate("typeof window.feather === 'object'");
          if (isToolbar) throw new Error(`SECURITY VIOLATION: toolbar exposed at ${t.url}`);
        } finally {
          pageWs.close();
        }
      }
      return `${targets.length} page target(s), 128-bit hex IDs, 0 toolbar targets exposed`;
    });

    browserWs = await connectCdp(inst.version.webSocketDebuggerUrl);

    await runCheck('handshake.browser_get_version', async () => {
      const bv = await browserWs.send('Browser.getVersion');
      if (!bv.product || !bv.protocolVersion) throw new Error(`Invalid Browser.getVersion: ${JSON.stringify(bv)}`);
      return `${bv.product} (js=${bv.jsVersion})`;
    });

    await runCheck('handshake.playwright_target_attach', async () => {
      const ctxs = await browserWs.send('Target.getBrowserContexts');
      if (!Array.isArray(ctxs.browserContextIds)) throw new Error('Target.getBrowserContexts missing browserContextIds');

      const evStart1 = browserWs.events.length;
      await browserWs.send('Target.setDiscoverTargets', { discover: true });
      const createdEv = await browserWs.waitForEvent('Target.targetCreated', { since: evStart1 });

      const evStart2 = browserWs.events.length;
      await browserWs.send('Target.setAutoAttach', {
        autoAttach: true,
        waitForDebuggerOnStart: false,
        flatten: true,
      });
      const attachedEv = await browserWs.waitForEvent('Target.attachedToTarget', { since: evStart2 });
      sessionId = attachedEv.params?.sessionId;
      if (!sessionId) throw new Error('Target.attachedToTarget missing sessionId');

      await browserWs.send('Page.enable', {}, sessionId);
      const frameTree = await browserWs.send('Page.getFrameTree', {}, sessionId);
      if (!frameTree?.frameTree?.frame?.id) throw new Error('Page.getFrameTree missing frame.id');

      const evStart3 = browserWs.events.length;
      await browserWs.send('Runtime.enable', {}, sessionId);
      const execCtx = await browserWs.waitForEvent('Runtime.executionContextCreated', {
        since: evStart3,
        sessionId,
      });
      await browserWs.send('DOM.enable', {}, sessionId);

      return `target=${createdEv.params?.targetInfo?.targetId?.slice(0, 12)}…, session=${sessionId.slice(0, 12)}…, ctxId=${execCtx.params?.context?.id}`;
    });

    await runCheck('navigation.rich_page_load_event', async () => {
      const evStart = browserWs.events.length;
      const targetUrl = `${server.baseUrl}/`;
      const nav = await browserWs.send('Page.navigate', { url: targetUrl }, sessionId);
      await browserWs.waitForEvent('Page.loadEventFired', { since: evStart, sessionId });
      const ft = await browserWs.send('Page.getFrameTree', {}, sessionId);
      const currentUrl = ft.frameTree?.frame?.url;
      if (currentUrl !== targetUrl) {
        throw new Error(`Expected frame URL ${targetUrl}, got ${currentUrl}`);
      }
      const title = await browserWs.evaluate('document.title', sessionId);
      return `frameId=${nav.frameId?.slice(0, 12)}…, title="${title}"`;
    });

    await runCheck('js.temporal_japanese_calendar', async () => {
      const res = await browserWs.evaluate(
        `(() => {
          const d = new Temporal.PlainDate(2026, 12, 7, 'japanese');
          return JSON.stringify({ era: d.era, eraYear: d.eraYear, year: d.year, month: d.month, day: d.day, cal: d.calendarId });
        })()`,
        sessionId,
      );
      const parsed = JSON.parse(res);
      if (parsed.era !== 'reiwa' || parsed.eraYear !== 8) {
        throw new Error(`Unexpected Temporal Japanese result: ${res}`);
      }
      return `era=${parsed.era}, eraYear=${parsed.eraYear}, date=${parsed.year}-${parsed.month}-${parsed.day}`;
    });

    await runCheck('js.intl_number_format', async () => {
      const formatted = await browserWs.evaluate(
        `new Intl.NumberFormat('en-US', { style: 'currency', currency: 'USD' }).format(1234.5)`,
        sessionId,
      );
      if (typeof formatted !== 'string' || !formatted.includes('1,234.50')) {
        throw new Error(`Unexpected Intl.NumberFormat output: ${JSON.stringify(formatted)}`);
      }
      return formatted;
    });

    await runCheck('js.promise_async_await', async () => {
      const asyncVal = await browserWs.evaluate('window.__asyncResult', sessionId);
      const syncOrder = await browserWs.evaluate(
        `(() => {
          window.__microtaskVal = 'sync';
          Promise.resolve(6).then(v => v * 7).then(v => { window.__microtaskVal = 'micro:' + v; });
          return window.__microtaskVal;
        })()`,
        sessionId,
      );
      const afterMicrotask = await browserWs.evaluate('window.__microtaskVal', sessionId);
      let apiRaw = await browserWs.evaluate('JSON.stringify(window.__apiResult)', sessionId);
      for (let attempt = 0; attempt < 20 && (apiRaw === 'null' || !apiRaw); attempt++) {
        await sleep(50);
        apiRaw = await browserWs.evaluate('JSON.stringify(window.__apiResult)', sessionId);
      }
      if (asyncVal !== 'resolved:42') {
        throw new Error(`Expected window.__asyncResult === "resolved:42", got ${JSON.stringify(asyncVal)}`);
      }
      if (syncOrder !== 'sync' || afterMicrotask !== 'micro:42') {
        throw new Error(`Microtask ordering mismatch: syncOrder=${syncOrder}, after=${afterMicrotask}`);
      }
      let apiParsed = null;
      try { apiParsed = JSON.parse(apiRaw); } catch {}
      if (!apiParsed || apiParsed.ok !== true || apiParsed.engine !== 'feather-local-server') {
        throw new Error(`Expected window.fetch('/api/data') ok:true inside AppContainer, got ${apiRaw}`);
      }
      return `pageAsync=${asyncVal}, microtaskOrder=${syncOrder}->${afterMicrotask}, api=${apiRaw}`;
    });

    await runCheck('dom.declarative_shadow_dom_and_slots', async () => {
      const raw = await browserWs.evaluate(
        `(() => {
          const host = document.getElementById('dsd-host');
          const sr = host && host.shadowRoot;
          const slot = sr && sr.querySelector('slot');
          const assigned = slot && slot.assignedElements ? slot.assignedElements() : [];
          return JSON.stringify({
            hasShadowRoot: !!sr,
            mode: sr ? sr.mode : null,
            assignedCount: assigned.length,
            assignedTexts: assigned.map(el => el.textContent),
          });
        })()`,
        sessionId,
      );
      const info = JSON.parse(raw);
      if (!info.hasShadowRoot || info.mode !== 'open' || info.assignedCount !== 2) {
        throw new Error(`Declarative Shadow DOM mismatch: ${raw}`);
      }
      return `mode=${info.mode}, slot.assignedElements().length=${info.assignedCount} (${info.assignedTexts.join(', ')})`;
    });

    await runCheck('dom.custom_elements_lifecycle', async () => {
      const raw = await browserWs.evaluate(
        `(() => {
          const el = document.getElementById('ce-demo');
          el.setAttribute('label', 'updated');
          return JSON.stringify({
            defined: typeof customElements.get('feather-card') === 'function',
            log: window.__ceLog,
          });
        })()`,
        sessionId,
      );
      const info = JSON.parse(raw);
      const hasConnected = info.log.some((e) => e.startsWith('connected:'));
      const hasAttrChange = info.log.includes('attr:label:initial->updated');
      if (!info.defined || !hasConnected || !hasAttrChange) {
        throw new Error(`Custom element lifecycle mismatch: ${raw}`);
      }
      return `log=[${info.log.join(', ')}]`;
    });

    await runCheck('canvas.2d_fillRect_jpeg_data_url', async () => {
      const dataUrl = await browserWs.evaluate('window.__canvasJpeg', sessionId);
      if (typeof dataUrl !== 'string' || !dataUrl.startsWith('data:image/jpeg;base64,')) {
        throw new Error(`Expected data:image/jpeg;base64,..., got ${String(dataUrl).slice(0, 80)}`);
      }
      const b64 = dataUrl.slice('data:image/jpeg;base64,'.length);
      const bytes = Buffer.from(b64, 'base64');
      if (bytes.length < 100 || bytes[0] !== 0xff || bytes[1] !== 0xd8 || bytes[2] !== 0xff) {
        throw new Error(`Decoded JPEG invalid: len=${bytes.length}, header=${bytes.subarray(0, 4).toString('hex')}`);
      }
      return `data:image/jpeg;base64,… (${bytes.length} bytes, SOI=FFD8FF)`;
    });

    await runCheck('html5.form_and_input_validation', async () => {
      const raw = await browserWs.evaluate(
        `(() => {
          const form = document.getElementById('demo-form');
          const inp = document.getElementById('email-input');
          const validInitial = inp.checkValidity() && form.checkValidity();
          inp.value = 'bad';
          const invalidAfter = inp.checkValidity();
          inp.value = 'dev@feather.local';
          return JSON.stringify({ validInitial, invalidAfter, restored: inp.checkValidity() });
        })()`,
        sessionId,
      );
      const info = JSON.parse(raw);
      if (!info.validInitial || info.invalidAfter !== false || !info.restored) {
        throw new Error(`HTML5 validation check failed: ${raw}`);
      }
      return `validInitial=${info.validInitial}, invalidAfter=${info.invalidAfter}, restored=${info.restored}`;
    });

    await runCheck('assets.png_loaded_and_tracker_blocked', async () => {
      const raw = await browserWs.evaluate(
        `(() => {
          const logo = document.getElementById('logo');
          const tracker = document.getElementById('tracker-img');
          return JSON.stringify({
            logoComplete: !!logo.complete,
            logoNaturalW: logo.naturalWidth,
            logoNaturalH: logo.naturalHeight,
            trackerNaturalW: tracker ? tracker.naturalWidth : -1,
          });
        })()`,
        sessionId,
      );
      const info = JSON.parse(raw);
      const serverSawLogo = server.requestLog.some((u) => u.startsWith('/logo.png'));
      if (!serverSawLogo || info.logoNaturalW !== 64 || info.logoNaturalH !== 64 || info.trackerNaturalW !== 0) {
        throw new Error(`Asset/tracker mismatch: serverSawLogo=${serverSawLogo}, info=${raw}`);
      }
      return `logoServed=${serverSawLogo} (natural=${info.logoNaturalW}x${info.logoNaturalH}), trackerNaturalW=${info.trackerNaturalW} (blocked)`;
    });

    await runCheck('layout.grid_and_flex_box_model', async () => {
      const doc = await browserWs.send('DOM.getDocument', { depth: 3 }, sessionId);
      const rootId = doc.root?.nodeId;
      const gridQ = await browserWs.send('DOM.querySelector', { nodeId: rootId, selector: '#grid-box' }, sessionId);
      const flexQ = await browserWs.send('DOM.querySelector', { nodeId: rootId, selector: '#flex-box' }, sessionId);
      if (!gridQ.nodeId || !flexQ.nodeId) {
        throw new Error(`Missing nodeIds: grid=${gridQ.nodeId}, flex=${flexQ.nodeId}`);
      }
      const gridBox = await browserWs.send('DOM.getBoxModel', { nodeId: gridQ.nodeId }, sessionId);
      const flexBox = await browserWs.send('DOM.getBoxModel', { nodeId: flexQ.nodeId }, sessionId);
      const gw = gridBox.model?.width ?? 0;
      const gh = gridBox.model?.height ?? 0;
      const fw = flexBox.model?.width ?? 0;
      const fh = flexBox.model?.height ?? 0;
      if (gw <= 0 || gh <= 0 || fw <= 0 || fh <= 0) {
        throw new Error(`Zero layout geometry: grid=${gw}x${gh}, flex=${fw}x${fh}`);
      }
      return `#grid-box=${gw}x${gh}px, #flex-box=${fw}x${fh}px`;
    });

    await runCheck('screenshot.zero_disk_png', async () => {
      const shot = await browserWs.send('Page.captureScreenshot', { format: 'png' }, sessionId);
      if (typeof shot.data !== 'string' || shot.data.length === 0) {
        throw new Error('Page.captureScreenshot returned empty data');
      }
      const png = Buffer.from(shot.data, 'base64');
      const sig = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
      if (png.length < 500 || !png.subarray(0, 8).equals(sig)) {
        throw new Error(`Invalid PNG screenshot: len=${png.length}, header=${png.subarray(0, 8).toString('hex')}`);
      }
      const width = png.readUInt32BE(16);
      const height = png.readUInt32BE(20);
      return `${png.length} bytes PNG (${width}x${height}, sig=89504E47)`;
    });

    await runCheck('input.click_navigation_and_history', async () => {
      const doc = await browserWs.send('DOM.getDocument', { depth: 2 }, sessionId);
      const linkQ = await browserWs.send(
        'DOM.querySelector',
        { nodeId: doc.root.nodeId, selector: '#next-link' },
        sessionId,
      );
      if (!linkQ.nodeId) throw new Error('#next-link not found via DOM.querySelector');
      const box = await browserWs.send('DOM.getBoxModel', { nodeId: linkQ.nodeId }, sessionId);
      const q = box.model?.content;
      if (!Array.isArray(q) || q.length < 8) throw new Error(`Invalid #next-link box model: ${JSON.stringify(box)}`);
      const cx = Math.round((q[0] + q[2]) / 2);
      const cy = Math.round((q[1] + q[5]) / 2);

      const evStart = browserWs.events.length;
      await browserWs.send(
        'Input.dispatchMouseEvent',
        { type: 'mousePressed', x: cx, y: cy, button: 'left', clickCount: 1 },
        sessionId,
      );
      await browserWs.send(
        'Input.dispatchMouseEvent',
        { type: 'mouseReleased', x: cx, y: cy, button: 'left', clickCount: 1 },
        sessionId,
      );
      await browserWs.waitForEvent('Page.loadEventFired', { since: evStart, sessionId, timeoutMs: 10000 });

      const newUrl = await browserWs.evaluate('location.href', sessionId);
      const newTitle = await browserWs.evaluate('document.title', sessionId);
      const hist = await browserWs.send('Page.getNavigationHistory', {}, sessionId);
      if (!String(newUrl).endsWith('/next') || newTitle !== 'Next Target Page') {
        throw new Error(`Click did not navigate to /next: url=${newUrl}, title=${newTitle}`);
      }
      if (!Array.isArray(hist.entries) || hist.currentIndex < 1) {
        throw new Error(`Unexpected navigation history: ${JSON.stringify(hist)}`);
      }
      return `clicked (${cx},${cy}) -> ${newUrl} ("${newTitle}"), historyIndex=${hist.currentIndex}/${hist.entries.length - 1}`;
    });

    await runCheck('browser.clean_close_and_zero_orphans', async () => {
      const exitPromise = waitForExit(inst.proc, 8000);
      await browserWs.send('Browser.close');
      browserWs.close();
      browserWs = null;
      const exit = await exitPromise;
      await sleep(300);
      const treeAfter = await sampler.measure([inst.pid]);
      const orphans = listFeatherProcesses();
      if (!exit.exited || exit.code !== 0) {
        throw new Error(`Expected exit code 0 after Browser.close, got exited=${exit.exited}, code=${exit.code}`);
      }
      if (treeAfter.processCount !== 0 || orphans.length !== 0) {
        throw new Error(`Orphan processes remained: tree=${treeAfter.processCount}, featherProcs=${JSON.stringify(orphans)}`);
      }
      return `exitCode=0, processTreeAfter=0, featherOrphans=0`;
    });
  } finally {
    if (browserWs) browserWs.close();
    await inst.cleanup();
  }

  const passed = checks.filter((c) => c.ok).length;
  console.log(`  Summary: ${passed}/${checks.length} checks passed`);
  return { passed, total: checks.length, checks };
}

// ---------------------------------------------------------------------------
// 7. Part 2B: `tools/cdp-probe.mjs` Compatibility Check on `--engine feather`
// ---------------------------------------------------------------------------

async function runCdpProbeCompat() {
  console.log('\n=== Part 2B: tools/cdp-probe.mjs against feather.exe --engine feather --headless ===');
  const inst = await launchFeatherHeadless({ blockTrackers: true });
  const tmpOut = path.join(os.tmpdir(), `feather-cdp-probe-${Date.now()}.json`);
  try {
    const res = spawnSync(
      process.execPath,
      [path.join(repoRoot, 'tools', 'cdp-probe.mjs'), String(inst.port), 'cdp', tmpOut, '--open-tabs'],
      { encoding: 'utf8', timeout: 30000 },
    );
    let parsed = null;
    if (fs.existsSync(tmpOut)) {
      parsed = JSON.parse(fs.readFileSync(tmpOut, 'utf8'));
    }
    const entries = parsed ? Object.entries(parsed.checks ?? {}) : [];
    const passed = entries.filter(([, v]) => v.ok).length;
    const failed = entries.filter(([, v]) => !v.ok).map(([k, v]) => ({ check: k, error: v.value }));
    console.log(`  cdp-probe exit=${res.status}, passed=${passed}/${entries.length}`);
    for (const f of failed) {
      console.log(`    expected/reported gap: ${f.check} -> ${f.error}`);
    }
    return {
      exitCode: res.status,
      passed,
      total: entries.length,
      checks: parsed?.checks ?? {},
      failed,
    };
  } finally {
    await fs.promises.rm(tmpOut, { force: true }).catch(() => {});
    await inst.cleanup();
  }
}

// ---------------------------------------------------------------------------
// 8. Part 2C: `playwright-core` `chromium.connectOverCDP()` Probe (Honest Report)
// ---------------------------------------------------------------------------

async function runPlaywrightConnectProbe() {
  console.log('\n=== Part 2C: playwright-core chromium.connectOverCDP() Probe on --engine feather ===');
  const pwCoreEntry = path.join(repoRoot, 'third_party', 'playwright', 'packages', 'playwright-core', 'index.mjs');
  if (!fs.existsSync(pwCoreEntry)) {
    console.log('  SKIP: third_party/playwright/packages/playwright-core not built');
    return { available: false };
  }

  const { chromium } = await import(`file:///${pwCoreEntry.replace(/\\/g, '/')}`);
  const inst = await launchFeatherHeadless({ blockTrackers: true });
  const results = { available: true, httpEndpoint: null, wsEndpoint: null };

  try {
    try {
      const b = await chromium.connectOverCDP(inst.baseUrl, { timeout: 6000 });
      results.httpEndpoint = { ok: true, version: b.version() };
      await b.close();
    } catch (err) {
      results.httpEndpoint = { ok: false, error: String(err?.message ?? err).split('\n')[0] };
    }
    console.log(`  connectOverCDP(http://...): ${results.httpEndpoint.ok ? 'PASS' : 'GAP -> ' + results.httpEndpoint.error}`);

    try {
      const b = await chromium.connectOverCDP(inst.version.webSocketDebuggerUrl, { timeout: 6000 });
      results.wsEndpoint = { ok: true, version: b.version(), pages: b.contexts()[0]?.pages()?.length ?? 0 };
      await b.close();
    } catch (err) {
      results.wsEndpoint = { ok: false, error: String(err?.message ?? err).split('\n')[0] };
    }
    console.log(`  connectOverCDP(ws://...):   ${results.wsEndpoint.ok ? 'PASS' : 'GAP -> ' + results.wsEndpoint.error}`);
  } finally {
    await inst.cleanup();
  }
  return results;
}

// ---------------------------------------------------------------------------
// 9. Part 3: Apples-to-Apples 1 / 5 / 10-Tab + Close-Back-to-1 RAM Benchmark
// ---------------------------------------------------------------------------

async function waitForTabReady(browserWs, targetId, timeoutMs = 10000) {
  const { sessionId } = await browserWs.send('Target.attachToTarget', { targetId, flatten: true });
  const deadline = Date.now() + timeoutMs;
  try {
    while (Date.now() < deadline) {
      try {
        const ready = await browserWs.evaluate('Boolean(window.__tabReady && document.readyState === "complete")', sessionId);
        if (ready) {
          const info = await browserWs.evaluate(
            'JSON.stringify({ nodes: window.__tabState?.nodeCount || 0, jsBytes: window.__tabState?.serializedBytes || 0 })',
            sessionId,
          );
          return JSON.parse(info);
        }
      } catch {}
      await sleep(100);
    }
    return { nodes: 0, jsBytes: 0, timedOut: true };
  } finally {
    await browserWs.send('Target.detachFromTarget', { sessionId }).catch(() => {});
  }
}

async function getFeatherWorkerPids(browserWs) {
  try {
    const info = await browserWs.send('SystemInfo.getProcessInfo');
    return (info.processInfo ?? []).map((p) => Number(p.id)).filter((id) => Number.isInteger(id) && id > 0);
  } catch {
    return [];
  }
}

async function benchmarkFeather(server, sampler) {
  console.log('\n=== Part 3A: Benchmarking Feather Rust Engine (1 / 5 / 10 tabs -> close back to 1) ===');
  const inst = await launchFeatherHeadless({
    initialUrls: [`${server.baseUrl}/tab/0`],
    blockTrackers: true,
  });
  let ws = null;
  const stages = {};
  const seenPids = new Set([inst.pid]);
  const recordPids = (pids, sample) => {
    for (const p of pids) if (p) seenPids.add(p);
    for (const p of sample.processes ?? []) if (p?.pid) seenPids.add(p.pid);
  };

  try {
    ws = await connectCdp(inst.version.webSocketDebuggerUrl);
    const initialTargets = (await ws.send('Target.getTargets')).targetInfos.filter((t) => t.type === 'page');
    const keptTargetId = initialTargets[0]?.targetId;
    if (!keptTargetId) throw new Error('Feather started without an initial page target');

    const tab0Verify = await waitForTabReady(ws, keptTargetId);
    console.log(`  Verified /tab/0 workload: ${tab0Verify.nodes} DOM elements, ${tab0Verify.jsBytes} B JS state`);

    // 1 tab
    await sleep(1000);
    const pids1 = [inst.pid, ...(await getFeatherWorkerPids(ws))];
    stages.tabs1 = await sampler.measure(pids1);
    recordPids(pids1, stages.tabs1);
    console.log(`  [ 1 tab ] procs=${stages.tabs1.processCount}  PrivateWS=${stages.tabs1.privateWorkingSetMiB} MiB  PrivateCommit=${stages.tabs1.privateCommitMiB} MiB`);

    // Open tabs 1..4 (total 5 tabs)
    const openedIds = [];
    for (let i = 1; i <= 4; i++) {
      const { targetId } = await ws.send('Target.createTarget', { url: `${server.baseUrl}/tab/${i}` });
      openedIds.push(targetId);
    }
    await sleep(1000);
    const pids5 = [inst.pid, ...(await getFeatherWorkerPids(ws))];
    stages.tabs5 = await sampler.measure(pids5);
    recordPids(pids5, stages.tabs5);
    console.log(`  [ 5 tabs] procs=${stages.tabs5.processCount}  PrivateWS=${stages.tabs5.privateWorkingSetMiB} MiB  PrivateCommit=${stages.tabs5.privateCommitMiB} MiB`);

    // Open tabs 5..9 (total 10 tabs: 1 active + 9 background auto-compacted)
    for (let i = 5; i <= 9; i++) {
      const { targetId } = await ws.send('Target.createTarget', { url: `${server.baseUrl}/tab/${i}` });
      openedIds.push(targetId);
    }
    await sleep(1500);
    const pids10 = [inst.pid, ...(await getFeatherWorkerPids(ws))];
    stages.tabs10 = await sampler.measure(pids10);
    recordPids(pids10, stages.tabs10);
    console.log(`  [10 tabs] procs=${stages.tabs10.processCount}  PrivateWS=${stages.tabs10.privateWorkingSetMiB} MiB  PrivateCommit=${stages.tabs10.privateCommitMiB} MiB`);

    // Close 9 tabs via Target.closeTarget (back to 1 tab)
    for (const tid of openedIds) {
      await ws.send('Target.closeTarget', { targetId: tid });
    }
    await sleep(1000);
    const pidsBack1 = [inst.pid, ...(await getFeatherWorkerPids(ws))];
    stages.afterCloseTo1 = await sampler.measure(pidsBack1);
    console.log(`  [back 1 ] procs=${stages.afterCloseTo1.processCount}  PrivateWS=${stages.afterCloseTo1.privateWorkingSetMiB} MiB  PrivateCommit=${stages.afterCloseTo1.privateCommitMiB} MiB`);

    // Clean close via Browser.close
    const exitPromise = waitForExit(inst.proc, 8000);
    await ws.send('Browser.close');
    ws.close();
    ws = null;
    const exit = await exitPromise;
    await sleep(300);
    const treeAfterClose = await sampler.measure([inst.pid]);
    const orphans = listFeatherProcesses();
    console.log(`  [closed ] exitCode=${exit.code}, remainingTreeProcs=${treeAfterClose.processCount}, featherOrphans=${orphans.length}`);

    return {
      browser: 'Feather (Rust Engine)',
      binarySizes: {
        featherExeBytes: fs.statSync(featherExe).size,
        featherViewerExeBytes: fs.existsSync(workerExe) ? fs.statSync(workerExe).size : null,
      },
      version: inst.version.Browser,
      workloadSample: tab0Verify,
      stages,
      cleanClose: {
        exited: exit.exited,
        exitCode: exit.code,
        remainingTreeProcs: treeAfterClose.processCount,
        orphanFeatherProcs: orphans.length,
      },
    };
  } finally {
    if (ws) ws.close();
    const leftovers = await sampler.measure([...seenPids]).catch(() => ({ processes: [] }));
    for (const p of leftovers.processes ?? []) {
      killProcessTree(p.pid);
    }
    await inst.cleanup();
  }
}

async function benchmarkChromium(browserInfo, server, sampler) {
  console.log(`\n=== Part 3B: Benchmarking ${browserInfo.name} ${browserInfo.productVersion} (1 / 5 / 10 tabs -> close back to 1) ===`);
  const inst = await launchChromiumHeadless(browserInfo, `${server.baseUrl}/tab/0`);
  let ws = null;
  const stages = {};
  const seenPids = new Set([inst.pid]);
  const recordPids = (sample) => {
    for (const p of sample.processes ?? []) {
      if (p?.pid) seenPids.add(p.pid);
    }
  };

  try {
    ws = await connectCdp(inst.version.webSocketDebuggerUrl);

    // Wait for initial tab (/tab/0) to finish loading & running JS state.
    let keptTargetId = null;
    for (let i = 0; i < 40; i++) {
      const targets = (await ws.send('Target.getTargets')).targetInfos.filter((t) => t.type === 'page');
      const match = targets.find((t) => t.url.includes('/tab/0')) ?? targets[0];
      if (match) {
        keptTargetId = match.targetId;
        break;
      }
      await sleep(100);
    }
    if (!keptTargetId) throw new Error(`${browserInfo.name} started with no page target`);
    const tab0Verify = await waitForTabReady(ws, keptTargetId);
    console.log(`  Verified /tab/0 workload: ${tab0Verify.nodes} DOM elements, ${tab0Verify.jsBytes} B JS state`);

    // 1 tab
    await sleep(1000);
    stages.tabs1 = await sampler.measure([inst.pid]);
    recordPids(stages.tabs1);
    console.log(`  [ 1 tab ] procs=${stages.tabs1.processCount}  PrivateWS=${stages.tabs1.privateWorkingSetMiB} MiB  PrivateCommit=${stages.tabs1.privateCommitMiB} MiB`);

    // Open tabs 1..4 (total 5 tabs) & ensure every tab finished loading
    const openedIds = [];
    for (let i = 1; i <= 4; i++) {
      const { targetId } = await ws.send('Target.createTarget', { url: `${server.baseUrl}/tab/${i}` });
      openedIds.push(targetId);
      await waitForTabReady(ws, targetId);
    }
    await sleep(1000);
    stages.tabs5 = await sampler.measure([inst.pid]);
    recordPids(stages.tabs5);
    console.log(`  [ 5 tabs] procs=${stages.tabs5.processCount}  PrivateWS=${stages.tabs5.privateWorkingSetMiB} MiB  PrivateCommit=${stages.tabs5.privateCommitMiB} MiB`);

    // Open tabs 5..9 (total 10 tabs) & ensure every tab finished loading
    for (let i = 5; i <= 9; i++) {
      const { targetId } = await ws.send('Target.createTarget', { url: `${server.baseUrl}/tab/${i}` });
      openedIds.push(targetId);
      await waitForTabReady(ws, targetId);
    }
    await sleep(1500);
    stages.tabs10 = await sampler.measure([inst.pid]);
    recordPids(stages.tabs10);
    console.log(`  [10 tabs] procs=${stages.tabs10.processCount}  PrivateWS=${stages.tabs10.privateWorkingSetMiB} MiB  PrivateCommit=${stages.tabs10.privateCommitMiB} MiB`);

    // Close 9 tabs via Target.closeTarget (back to 1 tab)
    for (const tid of openedIds) {
      await ws.send('Target.closeTarget', { targetId: tid });
    }
    await sleep(1000);
    stages.afterCloseTo1 = await sampler.measure([inst.pid]);
    recordPids(stages.afterCloseTo1);
    console.log(`  [back 1 ] procs=${stages.afterCloseTo1.processCount}  PrivateWS=${stages.afterCloseTo1.privateWorkingSetMiB} MiB  PrivateCommit=${stages.afterCloseTo1.privateCommitMiB} MiB`);

    // Clean close via Browser.close, then ensure any straggler helper PIDs from this tree exit.
    const exitPromise = waitForExit(inst.proc, 8000);
    await ws.send('Browser.close').catch(() => {});
    ws.close();
    ws = null;
    const exit = await exitPromise;
    await sleep(600);
    let treeAfterClose = await sampler.measure([...seenPids]);
    if (treeAfterClose.processCount > 0) {
      for (const p of treeAfterClose.processes) {
        killProcessTree(p.pid);
      }
      await sleep(300);
      treeAfterClose = await sampler.measure([...seenPids]);
    }
    console.log(`  [closed ] exitCode=${exit.code}, remainingTreeProcs=${treeAfterClose.processCount}`);

    return {
      browser: inst.name,
      id: browserInfo.id,
      version: inst.version.Browser,
      workloadSample: tab0Verify,
      stages,
      cleanClose: {
        exited: exit.exited,
        exitCode: exit.code,
        remainingTreeProcs: treeAfterClose.processCount,
      },
    };
  } finally {
    if (ws) ws.close();
    const leftovers = await sampler.measure([...seenPids]).catch(() => ({ processes: [] }));
    for (const p of leftovers.processes ?? []) {
      killProcessTree(p.pid);
    }
    await inst.cleanup();
  }
}

function formatComparisonMarkdown(featherBench, chromiumBenches) {
  const lines = [];
  const rows = [
    ['1 tab', 'tabs1'],
    ['5 tabs', 'tabs5'],
    ['10 tabs', 'tabs10'],
    ['Close 9 -> 1 tab', 'afterCloseTo1'],
  ];

  for (const chr of chromiumBenches) {
    lines.push(`\n### Feather Rust Engine vs ${chr.browser} (Same Local 10-Tab Workload)`);
    lines.push('| Stage | Feather Procs | Feather Private WS | Feather Private Commit | ' +
      `${chr.id === 'chrome' ? 'Chrome' : 'Edge'} Procs | ${chr.id === 'chrome' ? 'Chrome' : 'Edge'} Private WS | ${chr.id === 'chrome' ? 'Chrome' : 'Edge'} Private Commit | Private WS Ratio | Private Commit Ratio |`);
    lines.push('|---|---:|---:|---:|---:|---:|---:|---:|---:|');
    for (const [label, key] of rows) {
      const f = featherBench.stages[key];
      const c = chr.stages[key];
      const wsRatio = f.privateWorkingSetBytes > 0 ? (c.privateWorkingSetBytes / f.privateWorkingSetBytes).toFixed(2) + 'x' : 'n/a';
      const pcRatio = f.privateCommitBytes > 0 ? (c.privateCommitBytes / f.privateCommitBytes).toFixed(2) + 'x' : 'n/a';
      lines.push(
        `| ${label} | ${f.processCount} | ${f.privateWorkingSetMiB.toFixed(2)} MiB | ${f.privateCommitMiB.toFixed(2)} MiB | ` +
        `${c.processCount} | ${c.privateWorkingSetMiB.toFixed(2)} MiB | ${c.privateCommitMiB.toFixed(2)} MiB | **${wsRatio}** | **${pcRatio}** |`,
      );
    }
  }
  return lines.join('\n');
}

// ---------------------------------------------------------------------------
// 10. Main Entrypoint
// ---------------------------------------------------------------------------

if (!fs.existsSync(featherExe)) {
  console.error(`ERROR: feather.exe not found at ${featherExe}`);
  process.exit(2);
}

const server = await startTestServer();
const sampler = await Win32MemSampler.create();

const report = {
  timestamp: new Date().toISOString(),
  host: {
    platform: process.platform,
    arch: process.arch,
    nodeVersion: process.version,
    featherExe,
    featherExeBytes: fs.statSync(featherExe).size,
    workerExeBytes: fs.existsSync(workerExe) ? fs.statSync(workerExe).size : null,
  },
  matrix: null,
  cdpProbe: null,
  playwrightConnectProbe: null,
  benchmark: null,
  orphansAtEnd: null,
};

try {
  if (runMatrix) {
    report.matrix = await runLiveCdpFeatureMatrix(server, sampler);
    report.cdpProbe = await runCdpProbeCompat();
    report.playwrightConnectProbe = await runPlaywrightConnectProbe();
  }

  if (runBench) {
    const installed = findInstalledChromiumBrowsers();
    const targets = withEdge ? installed : installed.slice(0, 1);
    const featherResult = await benchmarkFeather(server, sampler);
    const chromiumResults = [];
    for (const b of targets) {
      chromiumResults.push(await benchmarkChromium(b, server, sampler));
    }

    const ratios = {};
    for (const c of chromiumResults) {
      ratios[c.id] = {};
      for (const key of ['tabs1', 'tabs5', 'tabs10', 'afterCloseTo1']) {
        const f = featherResult.stages[key];
        const ch = c.stages[key];
        ratios[c.id][key] = {
          privateWorkingSetRatio: Number((ch.privateWorkingSetBytes / Math.max(1, f.privateWorkingSetBytes)).toFixed(2)),
          privateCommitRatio: Number((ch.privateCommitBytes / Math.max(1, f.privateCommitBytes)).toFixed(2)),
        };
      }
    }

    report.benchmark = {
      feather: featherResult,
      chromium: chromiumResults,
      ratios,
    };

    console.log(formatComparisonMarkdown(featherResult, chromiumResults));
  }

  await sleep(300);
  const remainingFeather = listFeatherProcesses();
  report.orphansAtEnd = { featherAndViewer: remainingFeather };
  console.log(`\n=== Final Orphan Check ===\n  Remaining feather.exe / feather-viewer.exe processes: ${remainingFeather.length}`);

  await fs.promises.mkdir(path.dirname(outFile), { recursive: true });
  await fs.promises.writeFile(outFile, JSON.stringify(report, null, 2));
  console.log(`  Raw JSON report written to: ${outFile}`);
} finally {
  sampler.close();
  await server.close();
}

const matrixFailed = report.matrix ? report.matrix.passed < report.matrix.total : false;
const orphansFound = (report.orphansAtEnd?.featherAndViewer?.length ?? 0) > 0;
process.exit(matrixFailed || orphansFound ? 1 : 0);
