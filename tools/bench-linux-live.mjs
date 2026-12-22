#!/usr/bin/env node
// Linux memory comparison on 10 live public websites, all tabs open.
//
// Answers "how much of this is just Chrome flags?" by measuring four setups:
//   1. chrome            stock headless Chrome/Chromium
//   2. chrome-flags      the same binary with exactly the flags Feather passes
//   3. feather-noblock   Feather with its ad/tracker blocker off
//   4. feather           Feather defaults
//
// Setups run one at a time, in a different order each round, with fresh profiles.
// Feather's tab closing is turned off so every setup keeps all 10 tabs open.
//
//   node tools/bench-linux-live.mjs --feather target/release/feather \
//     --chrome /usr/bin/google-chrome --runs 5 --out results.json [--no-sandbox]
import { spawn, execFileSync } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { parseArgs } from 'node:util';

const { values: opt } = parseArgs({
  options: {
    feather: { type: 'string', default: 'target/release/feather' },
    chrome: { type: 'string', default: '/usr/bin/google-chrome' },
    runs: { type: 'string', default: '5' },
    'settle-ms': { type: 'string', default: '12000' },
    out: { type: 'string' },
    'no-sandbox': { type: 'boolean', default: false },
  },
});
if (process.platform !== 'linux') throw new Error('This benchmark reads /proc and only runs on Linux.');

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
const SAMPLES = 5;
const sandbox = opt['no-sandbox'] ? ['--no-sandbox'] : [];
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const median = (xs) => [...xs].sort((a, b) => a - b)[Math.floor(xs.length / 2)];
const freePort = () =>
  new Promise((resolve) => {
    const s = net.createServer().listen(0, '127.0.0.1', () => {
      const { port } = s.address();
      s.close(() => resolve(port));
    });
  });

const chromeArgs = (port, dir) => [
  '--headless=new',
  // The page size Feather uses, so every setup lays out and paints the same pages.
  '--window-size=1280,983',
  `--remote-debugging-port=${port}`,
  `--user-data-dir=${dir}`,
  '--no-first-run',
  '--no-default-browser-check',
  '--disable-background-networking',
  '--disable-sync',
  '--disable-extensions',
  ...sandbox,
];
const featherArgs = (port, dir) => [
  '--headless',
  '--remote-debugging-port', String(port),
  '--data-dir', dir,
  '--memory-budget-mb', '0',
  '--discard-after-secs', '0',
  ...sandbox,
];

function processTree(root) {
  const children = new Map();
  for (const pid of fs.readdirSync('/proc').filter((e) => /^\d+$/.test(e))) {
    try {
      const stat = fs.readFileSync(`/proc/${pid}/stat`, 'utf8');
      const parent = stat.slice(stat.lastIndexOf(')') + 2).split(' ')[1];
      children.set(parent, [...(children.get(parent) ?? []), pid]);
    } catch {} // The process ended while we were listing.
  }
  const found = [];
  const queue = [String(root)];
  while (queue.length) {
    const pid = queue.pop();
    found.push(pid);
    queue.push(...(children.get(pid) ?? []));
  }
  return found;
}

function sampleMemory(root) {
  let privateKb = 0;
  let pssKb = 0;
  let procs = 0;
  for (const pid of processTree(root)) {
    try {
      const text = fs.readFileSync(`/proc/${pid}/smaps_rollup`, 'utf8');
      const field = (name) => Number(text.match(new RegExp(`^${name}:\\s+(\\d+)`, 'm'))?.[1] ?? 0);
      privateKb += field('Private_Clean') + field('Private_Dirty');
      pssKb += field('Pss');
      procs++;
    } catch {}
  }
  return { private_mib: privateKb / 1024, pss_mib: pssKb / 1024, procs };
}

async function withBrowser(bin, makeArgs, use) {
  const port = await freePort();
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'feather-bench-'));
  const proc = spawn(bin, makeArgs(port, dir), {
    stdio: 'ignore',
    detached: true,
    env: { ...process.env, FEATHER_BROWSER_BIN: opt.chrome },
  });
  try {
    for (let i = 0; ; i++) {
      try {
        const version = await (await fetch(`http://127.0.0.1:${port}/json/version`)).json();
        return await use({ port, pid: proc.pid, version });
      } catch (err) {
        if (i >= 200 || proc.exitCode !== null) throw err;
        await sleep(100);
      }
    }
  } finally {
    try {
      process.kill(-proc.pid, 'SIGKILL');
    } catch {}
    await sleep(500);
    fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  }
}

/** The exact Chromium flags Feather passes, read from the process it starts. */
async function readFeatherFlags() {
  return withBrowser(opt.feather, (p, d) => [...featherArgs(p, d), '--no-blocker'], async ({ pid }) => {
    for (const child of processTree(pid).slice(1)) {
      const args = fs.readFileSync(`/proc/${child}/cmdline`, 'utf8').split('\0').filter(Boolean);
      if (args.some((a) => a.startsWith('--type=')) || !args.some((a) => a.startsWith('--user-data-dir='))) continue;
      return args.filter(
        (a) => a.startsWith('--') && !/^--(user-data-dir|remote-|headless|no-sandbox|proxy-pac-url)/.test(a),
      );
    }
    throw new Error("could not find Feather's Chromium process");
  });
}

const featherFlags = await readFeatherFlags();
const setups = {
  chrome: [opt.chrome, (p, d) => [...chromeArgs(p, d), 'about:blank']],
  'chrome-flags': [opt.chrome, (p, d) => [...chromeArgs(p, d), ...featherFlags, 'about:blank']],
  'feather-noblock': [opt.feather, (p, d) => [...featherArgs(p, d), '--no-blocker']],
  feather: [opt.feather, featherArgs],
};

let chromeVersion = '';
async function measure(name) {
  return withBrowser(...setups[name], async ({ port, pid, version }) => {
    chromeVersion = version.Browser;
    await Promise.all(SITES.map((url) => fetch(`http://127.0.0.1:${port}/json/new?${encodeURIComponent(url)}`, { method: 'PUT' })));
    await sleep(Number(opt['settle-ms']));
    const samples = [];
    for (let i = 0; i < SAMPLES; i++) {
      samples.push(sampleMemory(pid));
      await sleep(400);
    }
    const tabs = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
    return {
      private_mib: Math.round(median(samples.map((s) => s.private_mib))),
      pss_mib: Math.round(median(samples.map((s) => s.pss_mib))),
      procs: median(samples.map((s) => s.procs)),
      pages_loaded: tabs.filter((t) => t.type === 'page' && t.url.startsWith('http') && t.title).length,
    };
  });
}

const names = Object.keys(setups);
const runs = Object.fromEntries(names.map((n) => [n, []]));
for (let round = 0; round < Number(opt.runs); round++) {
  const order = names.map((_, i) => names[(i + round) % names.length]);
  for (const name of order) {
    const result = await measure(name);
    runs[name].push(result);
    console.log(`round ${round + 1}  ${name.padEnd(16)} ${JSON.stringify(result)}`);
  }
}

const base = median(runs.chrome.map((r) => r.private_mib));
const summary = names.map((name) => {
  const values = runs[name].map((r) => r.private_mib);
  return {
    setup: name,
    private_mib_median: median(values),
    private_mib_min: Math.min(...values),
    private_mib_max: Math.max(...values),
    pss_mib_median: median(runs[name].map((r) => r.pss_mib)),
    procs_median: median(runs[name].map((r) => r.procs)),
    vs_chrome_pct: Math.round((median(values) / base - 1) * 1000) / 10,
  };
});
console.table(summary);

const report = {
  timestamp: new Date().toISOString(),
  environment: {
    kernel: os.release(),
    wsl: /microsoft/i.test(os.release()),
    cpu: os.cpus()[0]?.model.trim(),
    cpu_threads: os.cpus().length,
    ram_gib: Math.round(os.totalmem() / 2 ** 30),
    chrome: chromeVersion,
    feather: execFileSync(opt.feather, ['--version'], { encoding: 'utf8' }).trim(),
  },
  method: { sites: SITES, runs: Number(opt.runs), settle_ms: Number(opt['settle-ms']), samples_per_run: SAMPLES, headless: true, feather_flags: featherFlags },
  summary,
  runs,
};
if (opt.out) fs.writeFileSync(opt.out, `${JSON.stringify(report, null, 2)}\n`);
