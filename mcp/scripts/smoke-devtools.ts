/**
 * End-to-end smoke test for Chrome DevTools MCP drop-in compatibility mode
 * (`--compat devtools` / `FEATHER_MCP_COMPAT=devtools`).
 *
 * Tests all 32 chrome-devtools-mcp tools against real headless Feather Browser.
 * Run with: npm run build && npm run smoke:devtools
 */
import { strict as assert } from "node:assert";
import { existsSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";

import { Client } from "@modelcontextprotocol/client";
import { getDefaultEnvironment, StdioClientTransport } from "@modelcontextprotocol/client/stdio";

const EXPECTED_DEVTOOLS_TOOLS = [
  "click",
  "click_at",
  "close_page",
  "drag",
  "emulate",
  "evaluate_script",
  "fill",
  "fill_form",
  "get_console_message",
  "get_css_styles",
  "get_network_request",
  "handle_dialog",
  "hover",
  "list_console_messages",
  "list_network_requests",
  "list_pages",
  "mock_network",
  "navigate_page",
  "new_page",
  "performance_analyze_insight",
  "performance_start_trace",
  "performance_stop_trace",
  "press_key",
  "remove_network_mock",
  "resize_page",
  "select_page",
  "take_heapsnapshot",
  "take_screenshot",
  "take_snapshot",
  "type_text",
  "upload_file",
  "wait_for"
];

const PAGE_MAIN = `<!doctype html><html><head><title>DevTools Compat Home</title><style>
  #styled-btn { color: rgb(255, 0, 0); font-size: 18px; display: inline-block; }
</style></head><body>
<h1>DevTools MCP Test</h1>
<p><a href="/page2">Go Page 2</a></p>
<button id="styled-btn" onclick="this.textContent = 'Tapped ' + (++window.taps)">Tapped 0</button>
<button id="hover-target" onmouseenter="document.getElementById('hover-res').textContent = 'hovered-dt'">Hover Me</button>
<div id="hover-res">idle</div>
<div id="drag-from" draggable="true" tabindex="0" style="width:100px;height:30px;background:#ddd">Drag From</div>
<div id="drag-to" tabindex="0" style="width:140px;height:40px;background:#eef">Drag To</div>
<div id="drag-res">not-dropped</div>
<form id="dt-form" action="/done" method="get">
  <label for="u">User</label> <input id="u" name="u">
  <label for="k">Focus Box</label> <input id="k" name="k">
  <label><input type="checkbox" id="chk" name="chk"> Agree</label>
  <select id="tier" name="tier"><option value="basic">Basic</option><option value="pro">Pro</option></select>
  <button id="go-btn" type="submit">Send</button>
</form>
<p><label for="up">File</label> <input type="file" id="up"></p>
<div id="up-res">no-file</div>
<button id="ask-btn" onclick="document.getElementById('dlg-res').textContent = 'prompt:' + String(window.prompt('Who?', 'anon'))">Ask Dialog</button>
<div id="dlg-res">dlg-idle</div>
<div id="delayed">waiting...</div>
<script>
  window.taps = 0;
  console.log('devtools-log-hello', 99);
  console.warn('devtools-warn-hello');
  console.error('devtools-err-hello');
  setTimeout(function () { document.getElementById('delayed').textContent = 'devtools-ready'; }, 200);
  fetch('/api/ping').then(function (r) { return r.text(); });
  document.getElementById('drag-from').addEventListener('dragstart', function (e) {
    if (e.dataTransfer) e.dataTransfer.setData('text/plain', 'dt-payload');
  });
  document.getElementById('drag-to').addEventListener('dragover', function (e) { e.preventDefault(); });
  document.getElementById('drag-to').addEventListener('drop', function (e) {
    e.preventDefault();
    var p = e.dataTransfer ? e.dataTransfer.getData('text/plain') : 'none';
    document.getElementById('drag-res').textContent = 'dropped:' + p;
  });
  document.getElementById('up').addEventListener('change', function (e) {
    var f = e.target.files && e.target.files[0];
    document.getElementById('up-res').textContent = f ? ('file:' + f.name) : 'empty';
  });
</script>
</body></html>`;

const web = http.createServer((req, res) => {
  const url = new URL(req.url ?? "/", "http://127.0.0.1");
  if (url.pathname === "/") {
    res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
    res.end(PAGE_MAIN);
  } else if (url.pathname === "/page2") {
    res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
    res.end("<!doctype html><title>DevTools Page 2</title><h1>Page Two</h1><p>Second view</p>");
  } else if (url.pathname === "/done") {
    res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
    res.end(`<!doctype html><title>Done</title><p>u=${url.searchParams.get("u")};k=${url.searchParams.get("k")};tier=${url.searchParams.get("tier")}</p>`);
  } else if (url.pathname === "/api/ping") {
    res.writeHead(200, { "Content-Type": "application/json" });
    res.end(JSON.stringify({ pong: true }));
  } else {
    res.writeHead(404, { "Content-Type": "text/plain" });
    res.end("not found");
  }
});
await new Promise<void>(resolve => web.listen(0, "127.0.0.1", resolve));
const base = `http://127.0.0.1:${(web.address() as AddressInfo).port}`;

const dataRoot = mkdtempSync(path.join(os.tmpdir(), "feather-mcp-devtools-"));
const client = new Client({ name: "feather-mcp-smoke-devtools", version: "1.0.0" });
const transport = new StdioClientTransport({
  command: process.execPath,
  args: ["dist/index.js", "--compat", "devtools"],
  env: { ...getDefaultEnvironment(), FEATHER_MCP_DATA_ROOT: dataRoot, ...(process.env.FEATHER_BIN ? { FEATHER_BIN: process.env.FEATHER_BIN } : {}),
    ...(process.env.FEATHER_NO_SANDBOX ? { FEATHER_NO_SANDBOX: process.env.FEATHER_NO_SANDBOX } : {}) },
  stderr: "inherit"
});
await client.connect(transport);

interface Called {
  text: string;
  isError: boolean;
  images: Array<{ data: string; mimeType: string }>;
}

async function call(name: string, args: Record<string, unknown> = {}): Promise<Called> {
  const result = await client.callTool({ name, arguments: args });
  const content = (result.content ?? []) as Array<{ type: string; text?: string; data?: string; mimeType?: string }>;
  const text = content.filter(part => part.type === "text").map(part => part.text ?? "").join("\n");
  const images = content.filter(part => part.type === "image").map(part => ({ data: part.data ?? "", mimeType: part.mimeType ?? "" }));
  return { text, isError: result.isError === true, images };
}

async function ok(name: string, args: Record<string, unknown> = {}): Promise<Called> {
  const result = await call(name, args);
  assert.ok(!result.isError, `${name} failed: ${result.text}`);
  return result;
}

function findUid(outline: string, labelPattern: RegExp): string {
  const re = new RegExp(`\\[[^\\]]*${labelPattern.source}[^\\]]*\\]\\((e\\d+)\\)`, labelPattern.flags);
  const match = re.exec(outline);
  assert.ok(match?.[1], `Could not find uid matching ${labelPattern} in:\n${outline}`);
  return match[1];
}

let step = 0;
function passed(what: string): void {
  console.error(`  ok ${++step} - ${what}`);
}

try {
  // 1. Verify exact 32 chrome-devtools-mcp tools
  const { tools } = await client.listTools();
  assert.deepEqual(tools.map(t => t.name).sort(), EXPECTED_DEVTOOLS_TOOLS);
  for (const tool of tools) {
    assert.ok(tool.title, `${tool.name} has no title`);
    assert.ok((tool.description ?? "").length > 40, `${tool.name} has a thin description`);
    assert.ok(tool.annotations, `${tool.name} has no annotations`);
  }
  passed(`lists all ${EXPECTED_DEVTOOLS_TOOLS.length} chrome-devtools-mcp tools`);

  // 2. Navigation: navigate_page (url/back/forward/reload), wait_for, take_snapshot
  const nav = await ok("navigate_page", { type: "url", url: base });
  assert.match(nav.text, /Page: DevTools Compat Home/);
  const waited = await ok("wait_for", { text: "devtools-ready" });
  assert.match(waited.text, /appeared after/);

  const snapPath = path.join(dataRoot, "dt-snap.md");
  const snap = await ok("take_snapshot", { filePath: snapPath });
  assert.match(snap.text, /Saved snapshot to/);
  assert.ok(readFileSync(snapPath, "utf8").includes("DevTools MCP Test"));

  await ok("navigate_page", { type: "url", url: `${base}/page2` });
  assert.match((await ok("navigate_page", { type: "back" })).text, /Page: DevTools Compat Home/);
  assert.match((await ok("navigate_page", { type: "forward" })).text, /Page: DevTools Page 2/);
  assert.match((await ok("navigate_page", { type: "back" })).text, /Page: DevTools Compat Home/);
  assert.match((await ok("navigate_page", { type: "reload", ignoreCache: true })).text, /Reloaded the page/);
  passed("navigate_page (url/back/forward/reload), wait_for, and take_snapshot work");

  // Refresh snapshot uids after reload
  const freshSnap = await ok("take_snapshot");
  const tapUid = findUid(freshSnap.text, /Tapped 0/);
  const hoverUid = findUid(freshSnap.text, /Hover Me/);
  const dragFromUid = findUid(freshSnap.text, /Drag From/);
  const dragToUid = findUid(freshSnap.text, /Drag To/);
  const userUid = findUid(freshSnap.text, /textbox: User/);
  const focusUid = findUid(freshSnap.text, /textbox: Focus Box/);
  const agreeUid = findUid(freshSnap.text, /checkbox: Agree/);
  const tierUid = findUid(freshSnap.text, /select: tier/);
  const uploadUid = findUid(freshSnap.text, /file: File/);
  const askUid = findUid(freshSnap.text, /Ask Dialog/);

  // 3. Input: click, click_at, hover, drag
  const clicked = await ok("click", { uid: tapUid, includeSnapshot: true });
  assert.match(clicked.text, /Tapped 1/);
  const tapRect = JSON.parse(
    (await ok("evaluate_script", { function: "(el) => { const r = el.getBoundingClientRect(); return { x: Math.round(r.left + r.width/2), y: Math.round(r.top + r.height/2) }; }", args: [{ uid: tapUid }] })).text
  ) as { x: number; y: number };
  const clickedAt = await ok("click_at", { x: tapRect.x, y: tapRect.y, includeSnapshot: true });
  assert.match(clickedAt.text, /Tapped 2/);
  assert.match((await ok("hover", { uid: hoverUid, includeSnapshot: true })).text, /hovered-dt/);
  assert.match((await ok("drag", { from_uid: dragFromUid, to_uid: dragToUid, includeSnapshot: true })).text, /dropped:dt-payload/);
  passed("click, click_at, hover, and drag work");

  // 4. Input: fill, fill_form, type_text, press_key, upload_file, handle_dialog
  await ok("fill", { uid: userUid, value: "ada" });
  await ok("fill_form", {
    elements: [
      { uid: agreeUid, value: true },
      { uid: tierUid, value: "Pro" }
    ]
  });
  await ok("click", { uid: focusUid });
  await ok("type_text", { text: "hello" });
  await ok("press_key", { key: "Backspace" });
  assert.equal((await ok("evaluate_script", { function: "(el) => el.value", args: [{ uid: focusUid }] })).text, "hell");

  const upFile = path.join(dataRoot, "dt-upload.txt");
  writeFileSync(upFile, "devtools upload", "utf8");
  assert.match((await ok("upload_file", { uid: uploadUid, filePath: upFile, includeSnapshot: true })).text, /file:dt-upload\.txt/);

  await ok("handle_dialog", { action: "accept", promptText: "Grace" });
  assert.match((await ok("click", { uid: askUid, includeSnapshot: true })).text, /prompt:Grace/);
  passed("fill, fill_form, type_text, press_key, upload_file, and handle_dialog work");

  // 5. Pages: list_pages, new_page, select_page, close_page
  assert.match((await ok("list_pages")).text, /0:.*\[selected\]/);
  const opened = await ok("new_page", { url: `${base}/page2` });
  assert.match(opened.text, /Opened new page 1/);
  assert.match((await ok("select_page", { pageId: 0 })).text, /Selected page 0/);
  assert.match((await ok("close_page", { pageId: 1 })).text, /Closed page 1/);
  passed("list_pages, new_page, select_page, and close_page work");

  // 6. Console, Network, CSS styles, Mocking
  const cList = await ok("list_console_messages");
  assert.match(cList.text, /devtools-log-hello 99/);
  const msgIdMatch = /#(\d+)\s+\[log\]\s+devtools-log-hello/.exec(cList.text);
  assert.ok(msgIdMatch?.[1], `expected log msgid in:\n${cList.text}`);
  const cDetail = await ok("get_console_message", { msgid: Number(msgIdMatch[1]) });
  assert.match(cDetail.text, /Console message #\d+ \[log\]/);
  assert.match(cDetail.text, /devtools-log-hello 99/);

  const nList = await ok("list_network_requests");
  assert.match(nList.text, /\/api\/ping/);
  const reqIdMatch = /#(\d+)\s+GET\s+200\s+\S*\/api\/ping/.exec(nList.text);
  assert.ok(reqIdMatch?.[1], `expected ping reqid in:\n${nList.text}`);
  const nDetail = await ok("get_network_request", { reqid: Number(reqIdMatch[1]) });
  assert.match(nDetail.text, /"pong":true/);

  const css = await ok("get_css_styles", { uid: tapUid, properties: ["color", "font-size"] });
  assert.match(css.text, /color: rgb\(255, 0, 0\)/);
  assert.match(css.text, /font-size: 18px/);

  await ok("mock_network", {
    urlPattern: "*/dt-mock*",
    action: "fulfill",
    status: 200,
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ dtMock: 42 })
  });
  assert.equal(
    (await ok("evaluate_script", { function: "async () => (await (await fetch('/dt-mock')).json()).dtMock" })).text,
    "42"
  );
  await ok("remove_network_mock", { urlPattern: "*/dt-mock*" });
  passed("list/get console & network, get_css_styles, mock_network, and remove_network_mock work");

  // 7. Emulation, resize_page, take_screenshot
  await ok("emulate", {
    networkConditions: "Offline",
    cpuThrottlingRate: 4,
    colorScheme: "dark",
    userAgent: "FeatherDevTools/1.5",
    geolocation: { latitude: 40.7128, longitude: -74.006 },
    viewport: { width: 800, height: 600 }
  });
  assert.equal((await ok("evaluate_script", { function: "() => window.matchMedia('(prefers-color-scheme: dark)').matches" })).text, "true");
  assert.equal((await ok("evaluate_script", { function: "() => navigator.userAgent" })).text, "FeatherDevTools/1.5");
  assert.equal((await ok("evaluate_script", { function: "() => fetch('/api/ping').then(() => 'online', () => 'offline')" })).text, "offline");
  await ok("emulate", { networkConditions: "No emulation", cpuThrottlingRate: 1, colorScheme: "auto", geolocation: null, userAgent: null, viewport: null });

  const resized = await ok("resize_page", { width: 640, height: 480 });
  assert.match(resized.text, /640x480 px/);
  const shotPath = path.join(dataRoot, "dt-shot.png");
  const shot = await ok("take_screenshot", { filePath: shotPath });
  assert.equal(shot.images.length, 1);
  assert.match(shot.text, /640x480 px PNG/);
  assert.ok(statSync(shotPath).size > 500);
  passed("emulate, resize_page, and take_screenshot work");

  // 8. Performance trace, insights, and V8 heap snapshot
  const tracePath = path.join(dataRoot, "dt-trace.json");
  await ok("performance_start_trace", { reload: true });
  const trStop = await ok("performance_stop_trace", { filePath: tracePath });
  assert.match(trStop.text, /Stopped performance trace: [1-9]\d* events/);
  assert.ok(existsSync(tracePath));

  const insight = await ok("performance_analyze_insight", { insightName: "LCP" });
  assert.match(insight.text, /Navigation:/);
  assert.match(insight.text, /JS Heap:/);
  assert.match(insight.text, /Insights:/);

  const heapPath = path.join(dataRoot, "dt.heapsnapshot");
  const heap = await ok("take_heapsnapshot", { filePath: heapPath });
  assert.match(heap.text, /Saved V8 heap snapshot/);
  assert.ok(existsSync(heapPath) && statSync(heapPath).size > 10_000);
  passed("performance_start_trace, performance_stop_trace, performance_analyze_insight, and take_heapsnapshot work");

  // 9. Verify FEATHER_MCP_COMPAT=devtools env var
  await client.close();
  const envClient = new Client({ name: "feather-mcp-devtools-env", version: "1.0.0" });
  const envTransport = new StdioClientTransport({
    command: process.execPath,
    args: ["dist/index.js"],
    env: { ...getDefaultEnvironment(), FEATHER_MCP_COMPAT: "devtools", FEATHER_MCP_DATA_ROOT: dataRoot },
    stderr: "inherit"
  });
  await envClient.connect(envTransport);
  assert.deepEqual((await envClient.listTools()).tools.map(t => t.name).sort(), EXPECTED_DEVTOOLS_TOOLS);
  await envClient.close();
  passed("FEATHER_MCP_COMPAT=devtools exposes all 32 tools");

  console.error(`\nDevTools compat smoke test passed (${step} checks).`);
} catch (error) {
  console.error(`\nDevTools compat smoke test FAILED after ${step} passing checks:\n${error instanceof Error ? (error.stack ?? error.message) : String(error)}`);
  process.exitCode = 1;
  await client.close().catch(() => undefined);
} finally {
  web.close();
  web.closeAllConnections();
  for (let attempt = 0; attempt < 20 && existsSync(dataRoot); attempt++) {
    try {
      rmSync(dataRoot, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
      break;
    } catch {
      await new Promise(resolve => setTimeout(resolve, 200));
    }
  }
}
