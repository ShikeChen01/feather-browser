#!/usr/bin/env node
// Windows: how memory changes once Feather suspends idle tabs.
//
// Opens the same 10 live sites in headless Chrome and headless Feather, then
// measures each process tree shortly after loading and again after
// Feather's 30-second suspend. No DevTools client stays connected, because
// Feather does not suspend tabs while one is.
//
//   node tools/bench-windows-idle.mjs --rounds 3 --out results.json
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { parseArgs } from 'node:util';

const { values: opt } = parseArgs({
  options: {
    feather: { type: 'string', default: 'target/release/feather.exe' },
    chrome: { type: 'string', default: 'C:/Program Files/Google/Chrome/Application/chrome.exe' },
    rounds: { type: 'string', default: '3' },
    out: { type: 'string' },
  },
});
if (process.platform !== 'win32') throw new Error('This benchmark only runs on Windows.');

const SITES = [
  'https://duckduckgo.com/?q=rust+browser',
  'https://en.wikipedia.org/wiki/Rust_(programming_language)',
  'https://github.com/rust-lang/rust',
  'https://www.python.org/',
  'https://www.rust-lang.org/',
  'https://news.ycombinator.com/',
  'https://developer.mozilla.org/en-US/docs/Web/CSS',
  'https://www.bbc.com/news',
  'https://www.youtube.com/results?search_query=rust',
  'https://www.linkedin.com/jobs/search?keywords=engineer',
];
const LOADED_MS = 15_000;
const IDLE_MS = 65_000;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const median = (xs) => [...xs].sort((a, b) => a - b)[Math.floor(xs.length / 2)];
const freePort = () =>
  new Promise((resolve) => {
    const s = net.createServer().listen(0, '127.0.0.1', () => {
      const { port } = s.address();
      s.close(() => resolve(port));
    });
  });

const PROCESS_QUERY = `
$m = @{}
Get-CimInstance Win32_PerfRawData_PerfProc_Process | % { $m[[int]$_.IDProcess] = @($_.WorkingSetPrivate, $_.PrivateBytes) }
Get-CimInstance Win32_Process | ? { $_.Name -match '^(chrome|feather|msedgewebview2)\\.exe$' } | % {
  $v = $m[[int]$_.ProcessId]; if ($v) { "$($_.ProcessId) $($_.ParentProcessId) $($v[0]) $($v[1])" } }`;

function measureTree(root) {
  const out = execFileSync('powershell', ['-NoProfile', '-Command', PROCESS_QUERY], { encoding: 'utf8', maxBuffer: 1e8 });
  const rows = out.trim().split(/\r?\n/).map((line) => line.split(' ').map(Number));
  const tree = new Set([root]);
  for (let size = 0; size !== tree.size; ) {
    size = tree.size;
    for (const [pid, parent] of rows) if (tree.has(parent)) tree.add(pid);
  }
  const mine = rows.filter(([pid]) => tree.has(pid));
  const mib = (column) => Math.round(mine.reduce((sum, row) => sum + row[column], 0) / 2 ** 20);
  return { private_ws_mib: mib(2), commit_mib: mib(3), procs: mine.length };
}

const setups = {
  chrome: {
    bin: opt.chrome,
    args: (port, dir) => ['--headless=new', `--remote-debugging-port=${port}`, `--user-data-dir=${dir}`, '--no-first-run', '--no-default-browser-check', '--disable-background-networking', '--disable-sync', '--disable-extensions', 'about:blank'],
    open: (port, _control, url) => fetch(`http://127.0.0.1:${port}/json/new?${encodeURIComponent(url)}`, { method: 'PUT' }),
  },
  feather: {
    bin: opt.feather,
    args: (port, dir, control) => ['--headless', '--remote-debugging-port', String(port), '--control-port', String(control), '--data-dir', dir],
    open: (_port, control, url) => fetch(`http://127.0.0.1:${control}/open?url=${encodeURIComponent(url)}`, { method: 'POST' }),
  },
};

const versions = {};
async function measure(name) {
  const { bin, args, open } = setups[name];
  const [port, control] = [await freePort(), await freePort()];
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'feather-bench-'));
  const proc = spawn(bin, args(port, dir, control), { stdio: 'ignore', windowsHide: true });
  const loaded = async () => {
    const tabs = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
    return tabs.filter((t) => t.type === 'page' && t.url.startsWith('http') && t.title).length;
  };
  try {
    for (let attempt = 0; ; attempt++) {
      try {
        versions[name] = (await (await fetch(`http://127.0.0.1:${port}/json/version`)).json()).Browser;
        if (name === 'feather') await fetch(`http://127.0.0.1:${control}/state`);
        break;
      } catch (err) {
        if (attempt >= 200) throw err;
        await sleep(100);
      }
    }
    for (const reply of await Promise.all(SITES.map((url) => open(port, control, url)))) {
      if (!reply.ok) throw new Error(`${name}: opening a tab failed with HTTP ${reply.status}`);
    }
    const opened = Date.now();
    await sleep(LOADED_MS);
    const after_loading = { ...measureTree(proc.pid), pages_loaded: await loaded() };
    await sleep(IDLE_MS - (Date.now() - opened));
    const after_idle = measureTree(proc.pid);
    return { after_loading, after_idle };
  } finally {
    try {
      execFileSync('taskkill', ['/PID', String(proc.pid), '/T', '/F'], { stdio: 'ignore' });
    } catch {}
    await sleep(1000);
    fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
  }
}

const names = Object.keys(setups);
const rounds = [];
for (let round = 1; round <= Number(opt.rounds); round++) {
  const results = await Promise.all(names.map(measure));
  rounds.push(Object.fromEntries(names.map((name, i) => [name, results[i]])));
  console.log(`round ${round}`, JSON.stringify(rounds.at(-1)));
}
const summary = {};
for (const name of names) {
  summary[name] = {};
  for (const phase of ['after_loading', 'after_idle']) {
    const of = (key) => median(rounds.map((r) => r[name][phase][key]));
    summary[name][phase] = { private_ws_mib: of('private_ws_mib'), commit_mib: of('commit_mib') };
  }
}
console.log(JSON.stringify(summary, null, 1));
const report = {
  timestamp: new Date().toISOString(),
  environment: { os_release: os.release(), cpu: os.cpus()[0]?.model.trim(), ram_gib: Math.round(os.totalmem() / 2 ** 30), versions },
  method: { sites: SITES, rounds: rounds.length, loaded_ms: LOADED_MS, idle_ms: IDLE_MS, headless: true },
  summary,
  rounds,
};
if (opt.out) fs.writeFileSync(opt.out, `${JSON.stringify(report, null, 2)}\n`);
