// Asks a real browser where it puts every element of a list of pages.
//
//   node chrome_boxes.mjs <chrome executable> <file with one address per line> <output file> [tabs]
//
// For each page: an 800 by 600 window, wait for the load event and the
// fonts, then every element in document order with its local name and
// getBoundingClientRect(). The output is lines of tab-separated fields:
//
//   # <browser version>
//   P <address> <width> <height> <scrollWidth> <scrollHeight> <compatMode>
//   E <local name> <x> <y> <width> <height>        (one per element of the page above)
//   X <address> <why the page could not be measured>
//
// The engine's own boxes are compared with these by `feather-reftest boxes`.
//
// The browser is started without a profile of anybody's (a new folder
// beside the output file, removed afterwards) and is told not to contact
// anything but the addresses given, which are on this machine.

import { spawn } from 'node:child_process';
import { createWriteStream, existsSync, mkdirSync, readFileSync, rmSync } from 'node:fs';
import path from 'node:path';

const [chrome, listFile, outFile, tabsWanted] = process.argv.slice(2);
if (!chrome || !listFile || !outFile) {
  console.error('usage: node chrome_boxes.mjs <chrome executable> <address list> <output file> [tabs]');
  process.exit(2);
}
const addresses = readFileSync(listFile, 'utf8')
  .split('\n')
  .map((line) => line.trim())
  .filter(Boolean);
const tabs = Math.max(1, Math.min(16, Number(tabsWanted) || 8));
const profile = path.join(path.dirname(path.resolve(outFile)), 'chrome-profile');
rmSync(profile, { recursive: true, force: true });
mkdirSync(profile, { recursive: true });

const browser = spawn(
  chrome,
  [
    '--headless=new',
    '--remote-debugging-port=0',
    `--user-data-dir=${profile}`,
    '--no-first-run',
    '--no-default-browser-check',
    '--disable-background-networking',
    '--disable-component-update',
    '--disable-sync',
    '--disable-default-apps',
    '--disable-extensions',
    '--disable-features=Translate,OptimizationHints,MediaRouter',
    '--metrics-recording-only',
    '--hide-scrollbars',
    '--force-device-scale-factor=1',
    'about:blank',
  ],
  { stdio: 'ignore' },
);

let socket = null;
let nextId = 1;
const waiting = new Map();
const listeners = new Map(); // sessionId -> (method, params) => void

function send(method, params = {}, sessionId) {
  const id = nextId++;
  socket.send(JSON.stringify({ id, method, params, sessionId }));
  return new Promise((resolve, reject) => waiting.set(id, { resolve, reject }));
}

// On Windows the program started may hand over to another process and
// exit, so the browser is closed by asking it, not by ending that program.
async function closeBrowser() {
  if (socket && socket.readyState === WebSocket.OPEN) {
    await Promise.race([send('Browser.close').catch(() => {}), new Promise((resolve) => setTimeout(resolve, 3000))]);
  }
  browser.kill();
  await new Promise((resolve) => setTimeout(resolve, 500));
  rmSync(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 300 });
}

async function fail(message) {
  console.error(message);
  await closeBrowser().catch(() => {});
  process.exit(1);
}

// The browser writes the port and path of its control socket into its
// profile folder once it listens.
const endpoint = await (async () => {
  const file = path.join(profile, 'DevToolsActivePort');
  for (let waited = 0; waited < 30000; waited += 100) {
    if (existsSync(file)) {
      const [port, where] = readFileSync(file, 'utf8').split(String.fromCharCode(10));
      if (port && where) return 'ws://127.0.0.1:' + port.trim() + where.trim();
    }
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  return fail('the browser did not start in 30 s');
})();

// One connection, many sessions: a message with an id gets one answer.
socket = new WebSocket(endpoint);
await new Promise((resolve, reject) => {
  socket.addEventListener('open', resolve, { once: true });
  socket.addEventListener('error', () => reject(new Error('cannot connect to the browser')), { once: true });
}).catch((error) => fail(error.message));

socket.addEventListener('message', (event) => {
  const message = JSON.parse(event.data);
  if (message.id !== undefined) {
    const entry = waiting.get(message.id);
    waiting.delete(message.id);
    if (!entry) return;
    if (message.error) entry.reject(new Error(message.error.message));
    else entry.resolve(message.result);
  } else if (message.sessionId && listeners.has(message.sessionId)) {
    listeners.get(message.sessionId)(message.method, message.params);
  }
});

// What runs in each page.
const measure = `(async () => {
  if (document.fonts && document.fonts.ready) await document.fonts.ready;
  const round = (value) => Math.round(value * 100) / 100;
  const elements = [];
  for (const element of document.querySelectorAll('*')) {
    const box = element.getBoundingClientRect();
    elements.push([element.localName, round(box.x), round(box.y), round(box.width), round(box.height)]);
  }
  const root = document.documentElement;
  return JSON.stringify({
    width: innerWidth,
    height: innerHeight,
    scrollWidth: root ? root.scrollWidth : 0,
    scrollHeight: root ? root.scrollHeight : 0,
    mode: document.compatMode,
    elements,
  });
})()`;

const TAB = String.fromCharCode(9);
const NEWLINE = String.fromCharCode(10);
const clean = (text) => String(text).replace(/\s+/g, ' ');

const version = await send('Browser.getVersion');
const out = createWriteStream(outFile);
out.write('# ' + clean(version.product) + NEWLINE);

let next = 0;
let done = 0;
let failed = 0;
const started = Date.now();

async function worker() {
  const { targetId } = await send('Target.createTarget', { url: 'about:blank' });
  const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true });
  let onLoad = null;
  listeners.set(sessionId, (method) => {
    if (method === 'Page.loadEventFired' && onLoad) onLoad();
  });
  await send('Page.enable', {}, sessionId);
  await send(
    'Emulation.setDeviceMetricsOverride',
    { width: 800, height: 600, deviceScaleFactor: 1, mobile: false },
    sessionId,
  );
  for (;;) {
    const index = next++;
    if (index >= addresses.length) break;
    const address = addresses[index];
    let record;
    try {
      const loaded = new Promise((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error('no load event in 20 s')), 20000);
        onLoad = () => {
          clearTimeout(timer);
          resolve();
        };
      });
      const navigation = await send('Page.navigate', { url: address }, sessionId);
      if (navigation.errorText) throw new Error(navigation.errorText);
      await loaded;
      const result = await send(
        'Runtime.evaluate',
        { expression: measure, awaitPromise: true, returnByValue: true },
        sessionId,
      );
      if (result.exceptionDetails) throw new Error(result.exceptionDetails.text || 'the page script failed');
      const page = JSON.parse(result.result.value);
      const lines = [
        ['P', address, page.width, page.height, page.scrollWidth, page.scrollHeight, page.mode].join(TAB),
      ];
      for (const [name, x, y, width, height] of page.elements) {
        lines.push(['E', clean(name), x, y, width, height].join(TAB));
      }
      record = lines.join(NEWLINE) + NEWLINE;
    } catch (error) {
      record = ['X', address, clean(error.message || error)].join(TAB) + NEWLINE;
      failed++;
    }
    onLoad = null;
    // One write per page, so that pages measured in different tabs do not mix.
    out.write(record);
    done++;
    if (done % 500 === 0) console.error(`${done} of ${addresses.length} pages`);
  }
  await send('Target.closeTarget', { targetId });
}

await Promise.all(Array.from({ length: Math.min(tabs, addresses.length) }, worker)).catch((error) =>
  fail(`stopped: ${error.message}`),
);
await new Promise((resolve) => out.end(resolve));
await closeBrowser();
socket.close();
console.log(
  `${version.product}: ${done} pages measured (${failed} failed) in ${((Date.now() - started) / 1000).toFixed(1)} s`,
);
process.exit(failed === addresses.length ? 1 : 0);
