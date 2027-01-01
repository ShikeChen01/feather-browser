// Drives a browser through the Chrome DevTools Protocol and reports what works.
//
//   node tools/cdp-probe.mjs <port> [cdp|ext|all] [result.json] [--open-tabs]
//
// "cdp" checks the automation surface an agent would use. "ext" asks the
// probe extension (tools/probe-extension) which chrome.* APIs work.
// --open-tabs also asks the browser to open tabs over the protocol; in
// Feather these currently appear as separate windows on the desktop.
// The script serves its own test page and points the first tab at it, so no
// internet access is needed. Start the browser with any tab open.
// Needs Node 22+ (built-in fetch and WebSocket); no packages.

import { writeFileSync } from 'node:fs';
import { createServer } from 'node:http';

const port = process.argv[2] ?? '9333';
const mode = process.argv[3] ?? 'all';
const outFile = process.argv.slice(4).find((arg) => !arg.startsWith('--'));
const openTabs = process.argv.includes('--open-tabs');
const base = `http://127.0.0.1:${port}`;

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const getJson = async (path, init) => (await fetch(base + path, init)).json();

function connect(url) {
  return new Promise((resolve, reject) => {
    const socket = new WebSocket(url);
    const pending = new Map();
    const events = [];
    let nextId = 0;
    socket.onerror = () => reject(new Error('could not connect to ' + url));
    socket.onmessage = (message) => {
      const data = JSON.parse(message.data);
      if (!data.id) return void events.push(data);
      const waiter = pending.get(data.id);
      pending.delete(data.id);
      if (data.error) waiter.reject(new Error(data.error.message));
      else waiter.resolve(data.result);
    };
    socket.onopen = () =>
      resolve({
        events,
        close: () => socket.close(),
        send(method, params = {}, sessionId) {
          const id = ++nextId;
          socket.send(JSON.stringify({ id, method, params, sessionId }));
          return new Promise((resolve, reject) => pending.set(id, { resolve, reject }));
        },
        async evaluate(expression) {
          const reply = await this.send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
          if (reply.exceptionDetails) {
            throw new Error(reply.exceptionDetails.exception?.description ?? reply.exceptionDetails.text);
          }
          return reply.result.value;
        },
      });
  });
}

const report = { port, checks: {} };
async function check(name, run) {
  try {
    report.checks[name] = { ok: true, value: await run() };
  } catch (error) {
    report.checks[name] = { ok: false, value: String(error?.message ?? error) };
  }
  const { ok, value } = report.checks[name];
  const text = typeof value === 'string' ? value : JSON.stringify(value);
  console.log(`${ok ? 'ok  ' : 'FAIL'} ${name}: ${text?.length > 300 ? text.slice(0, 300) + '…' : text}`);
}

const webPage = async () =>
  (await getJson('/json/list')).find((target) => target.type === 'page' && target.url.startsWith('http'));

// A local page for the browser to load, and the first tab pointed at it.
const server = createServer((request, response) => {
  response.setHeader('content-type', 'text/html');
  if (request.url === '/paints-nothing') {
    return void response.end(
      '<!doctype html><title>Paints nothing</title><script>window.got = [];' +
        'addEventListener("keydown", (e) => got.push(e.key)); addEventListener("click", () => got.push("click"))</script>' +
        '<body style="margin:0"><div style="height:400px"></div>'
    );
  }
  response.end(`<!doctype html><title>Probe page</title><h1>Probe page</h1><p>Served locally for ${request.url}</p>`);
});
await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
const site = `http://127.0.0.1:${server.address().port}`;

async function openTestPage() {
  for (const target of await getJson('/json/list')) {
    if (target.type !== 'page' || /^(chrome|edge|devtools|chrome-extension):/.test(target.url)) continue;
    const page = await connect(target.webSocketDebuggerUrl);
    // Never the browser's own interface (Feather's toolbar is a page too).
    if (await page.evaluate("typeof window.feather === 'object'")) {
      page.close();
      continue;
    }
    await page.send('Page.enable');
    await page.send('Page.navigate', { url: site + '/' });
    for (let i = 0; i < 40 && !page.events.some((event) => event.method === 'Page.loadEventFired'); i++) await sleep(250);
    page.close();
    return;
  }
  throw new Error('no tab to load the test page in');
}

async function cdpChecks() {
  let version;
  await check('http /json/version', async () => {
    version = await getJson('/json/version');
    return `${version.Browser}, protocol ${version['Protocol-Version']}`;
  });
  await check('http /json/list', async () =>
    (await getJson('/json/list')).map((target) => `${target.type} ${target.url.slice(0, 60)}`)
  );

  await check('SECURITY browser interface is not offered as a target', async () => {
    const exposed = [];
    for (const target of await getJson('/json/list')) {
      if (target.type !== 'page' || /^(https?|chrome-extension):/.test(target.url)) continue;
      const connection = await connect(target.webSocketDebuggerUrl);
      if (await connection.evaluate("typeof window.feather === 'object'")) exposed.push(target.url);
      connection.close();
    }
    if (exposed.length) throw new Error('EXPOSED ' + exposed.join(', '));
    return 'not exposed';
  });

  const target = await webPage();
  if (!target) return void console.log('no web page target: open a tab with a site first');
  const page = await connect(target.webSocketDebuggerUrl);
  await check('page: evaluate script', () => page.evaluate('document.title + " | " + location.href'));
  await check('page: navigate', async () => {
    await page.send('Page.enable');
    page.events.length = 0;
    await page.send('Page.navigate', { url: site + '/?cdp-probe' });
    for (let i = 0; i < 40 && !page.events.some((event) => event.method === 'Page.loadEventFired'); i++) await sleep(250);
    return page.evaluate('location.href + " | " + document.title');
  });
  await check('page: read text', () => page.evaluate('document.body.innerText.slice(0, 80)'));
  await check('page: accessibility tree', async () =>
    (await page.send('Accessibility.getFullAXTree')).nodes.length + ' nodes'
  );
  await check('page: DOM snapshot', async () =>
    (await page.send('DOMSnapshot.captureSnapshot', { computedStyles: [] })).documents.length + ' documents'
  );
  await check('page: screenshot', async () =>
    Math.round(((await page.send('Page.captureScreenshot', { format: 'png' })).data.length * 3) / 4 / 1024) + ' KB png'
  );
  await check('page: click by coordinates', async () => {
    await page.evaluate('window.__clicks = 0; document.addEventListener("click", () => window.__clicks++)');
    for (const type of ['mousePressed', 'mouseReleased']) {
      await page.send('Input.dispatchMouseEvent', { type, x: 100, y: 100, button: 'left', clickCount: 1 });
    }
    return (await page.evaluate('window.__clicks')) + ' click received';
  });
  await check('page: type text', async () => {
    await page.evaluate(
      'document.body.insertAdjacentHTML("afterbegin", "<input id=probe>"); document.getElementById("probe").focus()'
    );
    await page.send('Input.insertText', { text: 'hello from cdp' });
    return page.evaluate('document.getElementById("probe").value');
  });
  // Chromium holds a new page's first frame for up to 500 ms, and without
  // --allow-pre-commit-input it drops input until then while reporting success.
  // This page paints nothing, so it is held for the full time.
  await check('page: keys and clicks sent before the first frame arrive', async () => {
    page.events.length = 0;
    await page.send('Page.navigate', { url: site + '/paints-nothing' });
    for (let i = 0; i < 2000 && !page.events.some((event) => event.method === 'Page.loadEventFired'); i++) await sleep(1);
    for (const key of ['a', 'b', 'c']) {
      await page.send('Input.dispatchKeyEvent', { type: 'keyDown', key, text: key });
      await page.send('Input.dispatchKeyEvent', { type: 'keyUp', key });
    }
    for (const type of ['mousePressed', 'mouseReleased']) {
      await page.send('Input.dispatchMouseEvent', { type, x: 100, y: 100, button: 'left', clickCount: 1 });
    }
    const got = await page.evaluate('window.got.join(" ")');
    if (got !== 'a b c click') throw new Error(`only received "${got}"`);
    return got;
  });
  await check('page: cookies', async () => (await page.send('Network.getCookies')).cookies.length + ' cookies');
  await check('page: memory counters', async () => {
    await page.send('Performance.enable');
    const metrics = (await page.send('Performance.getMetrics')).metrics;
    const heap = metrics.find((metric) => metric.name === 'JSHeapUsedSize');
    return Math.round(heap.value / 1024) + ' KB JS heap';
  });
  page.close();

  const browser = await connect(version.webSocketDebuggerUrl);
  await check('browser: list targets', async () =>
    (await browser.send('Target.getTargets')).targetInfos.map((info) => `${info.type} ${info.url.slice(0, 50)}`)
  );
  await check('browser: process list', async () =>
    (await browser.send('SystemInfo.getProcessInfo')).processInfo.map((info) => info.type).join(',')
  );
  if (openTabs) {
    await check('browser: open a tab (Target.createTarget)', async () =>
      (await browser.send('Target.createTarget', { url: site + '/?created-over-cdp' })).targetId
    );
    await check('http: open a tab (PUT /json/new)', async () =>
      (await getJson(`/json/new?${site}/?created-over-http`, { method: 'PUT' })).id
    );
    await sleep(1500);
    await check('targets afterwards', async () =>
      (await getJson('/json/list')).map((target) => `${target.type} ${target.url.slice(0, 60)}`)
    );
    for (const target of await getJson('/json/list')) {
      if (target.url.includes('created-over-')) await fetch(`${base}/json/close/${target.id}`);
    }
  }
  browser.close();
}

async function extensionChecks() {
  const page = await webPage();
  if (page) {
    const connection = await connect(page.webSocketDebuggerUrl);
    // An idle service worker is stopped after about 30 s. Reloading the page
    // makes the content script message it, which starts it again.
    await connection.send('Page.reload');
    await sleep(2000);
    await check('content script ran', () =>
      connection.evaluate('document.documentElement.getAttribute("data-feather-probe")')
    );
    await check('content script reached the service worker', () =>
      connection.evaluate('document.documentElement.getAttribute("data-feather-probe-reply")')
    );
    connection.close();
  }
  let worker;
  for (let i = 0; i < 20 && !worker; i++) {
    worker = (await getJson('/json/list')).find(
      (target) => target.type === 'service_worker' && target.url.endsWith('/sw.js')
    );
    if (!worker) await sleep(500);
  }
  if (!worker) return void console.log('FAIL the probe extension has no running service worker');
  const connection = await connect(worker.webSocketDebuggerUrl);
  const result = await connection.evaluate('probe()');
  connection.close();
  // Close the tab the probe opened: some browsers show it as a new window.
  for (const target of await getJson('/json/list')) {
    if (target.url.includes('opened-by-extension')) {
      result.results['tabs.create'].value += ` (opened as ${target.type}, closed again)`;
      await fetch(`${base}/json/close/${target.id}`);
    }
  }
  report.extension = result;
  console.log(`extension context: ${result.userAgent}`);
  console.log(`namespaces (${result.namespaces.length}): ${result.namespaces.join(' ')}`);
  for (const [name, { ok, value }] of Object.entries(result.results)) {
    const text = typeof value === 'string' ? value : JSON.stringify(value);
    console.log(`${ok ? 'ok  ' : 'FAIL'} ${name}: ${text?.length > 200 ? text.slice(0, 200) + '…' : text}`);
  }
  const passed = Object.values(result.results).filter((entry) => entry.ok).length;
  console.log(`extension APIs working: ${passed} of ${Object.keys(result.results).length}`);
}

await openTestPage();
if (mode === 'cdp' || mode === 'all') await cdpChecks();
if (mode === 'ext' || mode === 'all') await extensionChecks();
if (outFile) writeFileSync(outFile, JSON.stringify(report, null, 2));
server.close();
server.closeAllConnections();
