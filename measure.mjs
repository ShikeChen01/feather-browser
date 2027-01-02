// node measure.mjs <out.json> <v1.5.2 binary> <fixed binary> <chrome binary>
// Opens pages over DevTools and sends keys and a click the moment each has loaded.
import { spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const [outFile, before, after, chrome] = process.argv.slice(2);
const LAUNCHES = Number(process.env.LAUNCHES ?? 10);
const LOADS = Number(process.env.LOADS ?? 5);
const linux = process.platform === 'linux';
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const SWITCH = '--allow-pre-commit-input';

const listen =
  '<script>window.got = []; addEventListener("keydown", (e) => got.push(e.key), true);' +
  'addEventListener("click", () => got.push("click"), true)</script>';
const pages = {
  '/natural': `<!doctype html><title>Natural</title>${listen}<textarea rows=10 cols=60></textarea>`,
  '/held': `<!doctype html><title>Held</title>${listen}<body style="margin:0"><div style="height:400px"></div>`,
};
const server = createServer((request, response) => {
  response.setHeader('content-type', 'text/html');
  response.end(pages[request.url] ?? '');
});
await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
const site = `http://127.0.0.1:${server.address().port}`;

function connect(url) {
  return new Promise((resolve, reject) => {
    const socket = new WebSocket(url);
    const pending = new Map();
    const listeners = new Set();
    let nextId = 0;
    socket.onerror = (e) => reject(new Error(`could not connect to ${url}: ${e.message ?? ''}`));
    socket.onclose = () => pending.forEach((p) => p.reject(new Error('connection closed')));
    socket.onmessage = (message) => {
      const data = JSON.parse(message.data);
      if (!data.id) return listeners.forEach((run) => run(data));
      const waiter = pending.get(data.id);
      pending.delete(data.id);
      if (data.error) waiter.reject(new Error(data.error.message));
      else waiter.resolve(data.result);
    };
    socket.onopen = () =>
      resolve({
        close: () => socket.close(),
        on: (run) => (listeners.add(run), () => listeners.delete(run)),
        send(method, params = {}, sessionId) {
          const id = ++nextId;
          socket.send(JSON.stringify({ id, method, params, sessionId }));
          return new Promise((resolve, reject) => pending.set(id, { resolve, reject }));
        },
        event(method, sessionId) {
          return new Promise((resolve, reject) => {
            const timer = setTimeout(() => reject(new Error(`no ${method} in 20 s`)), 20000);
            const off = this.on((data) => {
              if (data.method !== method || (sessionId && data.sessionId !== sessionId)) return;
              off();
              clearTimeout(timer);
              resolve(data.params);
            });
          });
        },
      });
  });
}

async function load(browser, kind) {
  const { targetId } = await browser.send('Target.createTarget', { url: 'about:blank' });
  const { sessionId } = await browser.send('Target.attachToTarget', { targetId, flatten: true });
  const send = (method, params) => browser.send(method, params, sessionId);
  const evaluate = async (expression) =>
    (await send('Runtime.evaluate', { expression, returnByValue: true })).result.value;
  await send('Page.enable');
  if (kind === 'natural') {
    // What Playwright's setViewportSize sends.
    await send('Emulation.setDeviceMetricsOverride', { width: 1280, height: 720, deviceScaleFactor: 1, mobile: false });
  }
  const loaded = browser.event('Page.loadEventFired', sessionId);
  await send('Page.navigate', { url: `${site}/${kind}` });
  await loaded;
  if (kind === 'natural') await evaluate('document.querySelector("textarea").focus()');
  const firstKeyAt = await evaluate('performance.now()');
  for (const key of ['a', 'b', 'c', 'd']) {
    const code = `Key${key.toUpperCase()}`;
    await send('Input.dispatchKeyEvent', { type: 'keyDown', key, code, text: key });
    await send('Input.dispatchKeyEvent', { type: 'keyUp', key, code });
  }
  for (const type of ['mousePressed', 'mouseReleased']) {
    await send('Input.dispatchMouseEvent', { type, x: 100, y: 100, button: 'left', clickCount: 1 });
  }
  const got = await evaluate('got.join(" ")');
  const visibility = await evaluate('document.visibilityState');
  await sleep(kind === 'held' ? 650 : 100);
  const field = kind === 'natural' ? await evaluate('document.querySelector("textarea").value') : undefined;
  const paint = await evaluate('performance.getEntriesByName("first-paint")[0]?.startTime ?? null');
  await browser.send('Target.closeTarget', { targetId });
  const ok = got === 'a b c d click' && (field === undefined || field === 'abcd');
  return { ok, got, field, visibility, first_key_ms: Math.round(firstKeyAt), first_paint_ms: paint && Math.round(paint) };
}

let port = 21000;
async function launch(config) {
  port += 1;
  const args = [`--remote-debugging-port=${port}`];
  let profile;
  if (config.headless) args.push(config.chrome ? '--headless=new' : '--headless');
  if (linux) args.push('--no-sandbox');
  if (config.chrome) {
    profile = mkdtempSync(join(tmpdir(), 'early-input-'));
    args.push(`--user-data-dir=${profile}`, '--no-first-run', '--no-default-browser-check', '--use-mock-keychain', '--password-store=basic');
    if (linux) args.push('--disable-dev-shm-usage');
    if (config.withSwitch) args.push(SWITCH);
    args.push('about:blank');
  } else {
    args.push('--browser-bin', chrome);
  }
  const child = spawn(config.bin, args, { stdio: 'ignore' });
  const result = { natural: [], held: [], suppressed: {} };
  let browser;
  try {
    let version;
    for (let i = 0; i < 450 && !version; i++) {
      await sleep(100);
      version = await fetch(`http://127.0.0.1:${port}/json/version`).then((r) => r.json()).catch(() => undefined);
    }
    if (!version) throw new Error('DevTools never answered');
    result.browser = version.Browser;
    browser = await connect(version.webSocketDebuggerUrl);
    for (let i = 0; i < LOADS; i++) result.natural.push(await load(browser, 'natural'));
    // Chromium's own record of the input it dropped, for the held page only.
    const off = browser.on(({ method, params }) => {
      if (method !== 'Tracing.dataCollected') return;
      for (const event of params.value) {
        if (!/suppress/i.test(event.name + JSON.stringify(event.args ?? {}))) continue;
        const key = `${event.name} ${JSON.stringify(event.args)}`;
        result.suppressed[key] = (result.suppressed[key] ?? 0) + 1;
      }
    });
    await browser.send('Tracing.start', { traceConfig: { includedCategories: ['input'] } });
    for (let i = 0; i < LOADS; i++) result.held.push(await load(browser, 'held'));
    const complete = browser.event('Tracing.tracingComplete');
    await browser.send('Tracing.end');
    await complete;
    off();
  } catch (error) {
    result.error = String(error?.message ?? error);
  }
  browser?.close();
  const exited = new Promise((resolve) => child.once('exit', resolve));
  if (child.exitCode === null) {
    child.kill('SIGTERM');
    await Promise.race([exited, sleep(8000).then(() => child.kill('SIGKILL'))]);
  }
  if (profile) try { rmSync(profile, { recursive: true, force: true, maxRetries: 5 }); } catch {}
  return result;
}

const configs = [];
for (const headless of [false, true]) {
  const mode = headless ? 'headless' : 'visible';
  configs.push(
    { name: `feather v1.5.2, ${mode}`, bin: before, headless },
    { name: `feather v1.5.2 plus the switch, ${mode}`, bin: after, headless },
    { name: `chrome, ${mode}`, bin: chrome, chrome: true, headless },
    { name: `chrome plus the switch, ${mode}`, bin: chrome, chrome: true, withSwitch: true, headless }
  );
}
const report = { platform: process.platform, launches: LAUNCHES, loads_per_page_per_launch: LOADS, configs: {} };
for (const config of configs) report.configs[config.name] = { launches: [] };
// One launch of each in turn, so a slow spell on the machine hits all of them.
for (let i = 0; i < LAUNCHES; i++) {
  for (const config of configs) report.configs[config.name].launches.push(await launch(config));
}
for (const [name, config] of Object.entries(report.configs)) {
  const line = {};
  for (const kind of ['natural', 'held']) {
    const loads = config.launches.flatMap((l) => l[kind]);
    line[kind] = `${loads.filter((l) => !l.ok).length} of ${loads.length} lost input`;
  }
  const errors = config.launches.filter((l) => l.error).map((l) => l.error);
  const dropped = config.launches.flatMap((l) => Object.values(l.suppressed)).reduce((a, b) => a + b, 0);
  const visibility = [...new Set(config.launches.flatMap((l) => [...l.natural, ...l.held].map((x) => x.visibility)))];
  config.summary = { ...line, suppressed_events: dropped, visibility, errors };
  report.browser ??= config.launches.find((l) => l.browser)?.browser;
  console.log(name.padEnd(45), JSON.stringify(config.summary));
}
console.log(report.browser);
writeFileSync(outFile, JSON.stringify(report, null, 1));
server.close();
server.closeAllConnections();
process.exit(0);
