/**
 * End-to-end smoke test for Playwright MCP drop-in compatibility mode
 * (`--compat playwright`, `FEATHER_MCP_COMPAT=playwright`, and `--compat both`).
 *
 * Run with: npm run build && npm run smoke:compat
 */
import { strict as assert } from "node:assert";
import { existsSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import zlib from "node:zlib";

import { Client } from "@modelcontextprotocol/client";
import { getDefaultEnvironment, StdioClientTransport } from "@modelcontextprotocol/client/stdio";

const EXPECTED_COMPAT_TOOLS = [
  "browser_click",
  "browser_close",
  "browser_console_messages",
  "browser_drag",
  "browser_evaluate",
  "browser_file_upload",
  "browser_fill_form",
  "browser_handle_dialog",
  "browser_hover",
  "browser_navigate",
  "browser_navigate_back",
  "browser_network_requests",
  "browser_pdf_save",
  "browser_press_key",
  "browser_resize",
  "browser_select_option",
  "browser_snapshot",
  "browser_tabs",
  "browser_take_screenshot",
  "browser_type",
  "browser_wait_for"
];

function tinyPng(): Buffer {
  const table = Array.from({ length: 256 }, (_, n) => {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    return c >>> 0;
  });
  const crc = (data: Buffer): number => {
    let c = 0xffffffff;
    for (const byte of data) c = (table[(c ^ byte) & 0xff] as number) ^ (c >>> 8);
    return (c ^ 0xffffffff) >>> 0;
  };
  const chunk = (type: string, data: Buffer): Buffer => {
    const body = Buffer.concat([Buffer.from(type, "latin1"), data]);
    const length = Buffer.alloc(4);
    length.writeUInt32BE(data.length, 0);
    const sum = Buffer.alloc(4);
    sum.writeUInt32BE(crc(body), 0);
    return Buffer.concat([length, body, sum]);
  };
  const header = Buffer.alloc(13);
  header.writeUInt32BE(2, 0);
  header.writeUInt32BE(2, 4);
  header[8] = 8;
  header[9] = 2;
  const row = Buffer.alloc(1 + 2 * 3, 0x80);
  row[0] = 0;
  const pixels = Buffer.concat([row, row]);
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", header),
    chunk("IDAT", zlib.deflateSync(pixels)),
    chunk("IEND", Buffer.alloc(0))
  ]);
}

const PAGE_ONE = `<!doctype html><html><head><title>Compat Home</title><link rel="stylesheet" href="/style.css"></head><body>
<h1>Playwright Compat Test</h1>
<p><a href="/second">Go Second</a></p>
<img src="/pixel.png" alt="pixel">
<form id="demo" action="/submitted" method="get">
  <label for="user">Username</label> <input id="user" name="user" placeholder="User">
  <label><input type="checkbox" id="opt" name="opt"> Subscribe</label>
  <select id="plan" name="plan"><option value="free">Free</option><option value="pro">Pro</option></select>
  <label for="vol">Volume</label> <input type="range" id="vol" name="vol" min="0" max="100" value="25">
  <button id="submit-btn" type="submit">Submit Form</button>
</form>
<button id="inc" onclick="this.textContent = 'Clicks ' + (++window.n)">Clicks 0</button>
<button id="hover-btn" onmouseenter="document.getElementById('hover-state').textContent = 'hovered-ok'">Hover Target</button>
<div id="hover-state">idle</div>
<div id="drag-a" draggable="true" tabindex="0" style="width:100px;height:30px;background:#ddd">Source Box</div>
<div id="drag-b" tabindex="0" style="width:140px;height:40px;background:#eef">Target Box</div>
<div id="drag-state">not-dropped</div>
<p><label for="file-in">Attachment</label> <input type="file" id="file-in"></p>
<div id="file-state">no-file</div>
<button id="prompt-btn" onclick="document.getElementById('prompt-state').textContent = 'got:' + String(window.prompt('Name?', 'anon'))">Ask Prompt</button>
<div id="prompt-state">prompt-idle</div>
<div id="async-box">loading...</div>
<script>
  window.n = 0;
  console.log('compat-log-ok');
  console.warn('compat-warn-ok');
  console.error('compat-err-ok');
  setTimeout(function () { document.getElementById('async-box').textContent = 'async-ready-now'; }, 250);
  fetch('/api/status').then(function (r) { return r.text(); });
  document.getElementById('drag-a').addEventListener('dragstart', function (e) {
    if (e.dataTransfer) e.dataTransfer.setData('text/plain', 'compat-drag');
  });
  document.getElementById('drag-b').addEventListener('dragover', function (e) { e.preventDefault(); });
  document.getElementById('drag-b').addEventListener('drop', function (e) {
    e.preventDefault();
    var p = e.dataTransfer ? e.dataTransfer.getData('text/plain') : 'none';
    document.getElementById('drag-state').textContent = 'dropped:' + p;
  });
  document.getElementById('file-in').addEventListener('change', function (e) {
    var f = e.target.files && e.target.files[0];
    document.getElementById('file-state').textContent = f ? ('uploaded:' + f.name) : 'empty';
  });
</script>
</body></html>`;

const web = http.createServer((req, res) => {
  const url = new URL(req.url ?? "/", "http://127.0.0.1");
  if (url.pathname === "/") {
    res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
    res.end(PAGE_ONE);
  } else if (url.pathname === "/second") {
    res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
    res.end("<!doctype html><title>Second Compat Page</title><h1>Second Page</h1><p>Welcome to page 2</p>");
  } else if (url.pathname === "/submitted") {
    res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
    res.end(
      `<!doctype html><title>Submitted</title><h1>Submitted</h1><p>user=${url.searchParams.get("user")};opt=${url.searchParams.get("opt")};plan=${url.searchParams.get("plan")};vol=${url.searchParams.get("vol")}</p>`
    );
  } else if (url.pathname === "/api/status") {
    res.writeHead(200, { "Content-Type": "application/json" });
    res.end(JSON.stringify({ ok: true }));
  } else if (url.pathname === "/style.css") {
    res.writeHead(200, { "Content-Type": "text/css" });
    res.end("body { margin: 8px; }");
  } else if (url.pathname === "/pixel.png") {
    res.writeHead(200, { "Content-Type": "image/png" });
    res.end(tinyPng());
  } else {
    res.writeHead(404, { "Content-Type": "text/plain" });
    res.end("not found");
  }
});
await new Promise<void>(resolve => web.listen(0, "127.0.0.1", resolve));
const base = `http://127.0.0.1:${(web.address() as AddressInfo).port}`;

const dataRoot = mkdtempSync(path.join(os.tmpdir(), "feather-mcp-compat-"));
const client = new Client({ name: "feather-mcp-smoke-compat", version: "1.0.0" });
const transport = new StdioClientTransport({
  command: process.execPath,
  args: ["dist/index.js", "--compat", "playwright"],
  env: { ...getDefaultEnvironment(), FEATHER_MCP_DATA_ROOT: dataRoot, ...(process.env.FEATHER_BIN ? { FEATHER_BIN: process.env.FEATHER_BIN } : {}) },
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

function findRef(outline: string, labelPattern: RegExp): string {
  const re = new RegExp(`\\[[^\\]]*${labelPattern.source}[^\\]]*\\]\\((e\\d+)\\)`, labelPattern.flags);
  const match = re.exec(outline);
  assert.ok(match?.[1], `Could not find ref matching ${labelPattern} in:\n${outline}`);
  return match[1];
}

let step = 0;
function passed(what: string): void {
  console.error(`  ok ${++step} - ${what}`);
}

try {
  // 1. Verify tools/list exposes the exact 21 browser_* tools
  const { tools } = await client.listTools();
  assert.deepEqual(tools.map(t => t.name).sort(), EXPECTED_COMPAT_TOOLS);
  for (const tool of tools) {
    assert.ok(tool.title, `${tool.name} has no title`);
    assert.ok((tool.description ?? "").length > 40, `${tool.name} has a thin description`);
    assert.ok(tool.annotations, `${tool.name} has no annotations`);
  }
  passed(`lists all ${EXPECTED_COMPAT_TOOLS.length} @playwright/mcp browser_* tools`);

  // 2. browser_navigate & browser_snapshot (including filename save)
  const nav = await ok("browser_navigate", { url: base });
  assert.match(nav.text, /Page: Compat Home/);
  assert.match(nav.text, /# Playwright Compat Test/);
  const snapFile = path.join(dataRoot, "snap.md");
  const snap = await ok("browser_snapshot", { filename: snapFile });
  assert.match(snap.text, /Saved snapshot to /);
  assert.ok(readFileSync(snapFile, "utf8").includes("Playwright Compat Test"));
  passed("browser_navigate and browser_snapshot (including filename save)");

  // 3. browser_wait_for (text, textGone, time)
  const waitedText = await ok("browser_wait_for", { text: "async-ready-now" });
  assert.match(waitedText.text, /Found after \d+ ms/);
  const waitedGone = await ok("browser_wait_for", { textGone: "loading..." });
  assert.match(waitedGone.text, /Found after \d+ ms/);
  const waitedTime = await ok("browser_wait_for", { time: 0.15 });
  assert.match(waitedTime.text, /Waited for \d+ ms/);
  passed("browser_wait_for supports text, textGone, and time (seconds)");

  // 4. browser_evaluate (arrow fn, async fn, element fn with ref, plain expression)
  const incRef = findRef(nav.text, /Clicks 0/);
  assert.equal((await ok("browser_evaluate", { function: "() => document.title" })).text, "Compat Home");
  assert.equal((await ok("browser_evaluate", { function: "async () => { const r = await fetch('/api/status'); return (await r.json()).ok; }" })).text, "true");
  assert.equal((await ok("browser_evaluate", { function: "(el) => el.textContent", ref: incRef })).text, "Clicks 0");
  assert.equal((await ok("browser_evaluate", { function: "6 * 7" })).text, "42");
  passed("browser_evaluate handles () => ..., async () => ..., (el) => ... with ref, and plain expressions");

  // 5. browser_click (by ref, doubleClick, and fallback by element label)
  const clicked = await ok("browser_click", { element: "Clicks button", ref: incRef });
  assert.match(clicked.text, /Clicks 1/);
  const dblClicked = await ok("browser_click", { element: "Clicks 1", doubleClick: true });
  assert.match(dblClicked.text, /Clicks 3/);
  passed("browser_click works by ref, element label fallback, and doubleClick");

  // 6. browser_hover, browser_drag, browser_file_upload (defaulting to first <input type="file">)
  const hoverRef = findRef(nav.text, /Hover Target/);
  const hovered = await ok("browser_hover", { element: "Hover Target", ref: hoverRef });
  assert.match(hovered.text, /hovered-ok/);

  const dragSrcRef = findRef(nav.text, /Source Box/);
  const dragDstRef = findRef(nav.text, /Target Box/);
  const dragRes = await ok("browser_drag", {
    startElement: "Source Box",
    startRef: dragSrcRef,
    endElement: "Target Box",
    endRef: dragDstRef
  });
  assert.match(dragRes.text, /dropped:compat-drag/);

  const sampleUpload = path.join(dataRoot, "note.txt");
  writeFileSync(sampleUpload, "hello compat", "utf8");
  const uploaded = await ok("browser_file_upload", { paths: [sampleUpload] });
  assert.match(uploaded.text, /Uploaded 1 file \(note\.txt/);
  assert.match(uploaded.text, /uploaded:note\.txt/);
  passed("browser_hover, browser_drag, and browser_file_upload (auto-targeting first file input)");

  // 7. browser_handle_dialog
  const dialogPolicy = await ok("browser_handle_dialog", { accept: true, promptText: "FeatherUser" });
  assert.match(dialogPolicy.text, /Dialogs will be accepted/);
  const promptRef = findRef(nav.text, /Ask Prompt/);
  const afterPrompt = await ok("browser_click", { ref: promptRef });
  assert.match(afterPrompt.text, /got:FeatherUser/);
  passed("browser_handle_dialog accepts prompt with custom promptText");

  // 8. browser_console_messages and browser_network_requests
  const consoleAll = await ok("browser_console_messages");
  assert.match(consoleAll.text, /compat-log-ok/);
  assert.match(consoleAll.text, /compat-warn-ok/);
  assert.match(consoleAll.text, /compat-err-ok/);
  const consoleErrOnly = await ok("browser_console_messages", { onlyErrors: true });
  assert.match(consoleErrOnly.text, /compat-err-ok/);
  assert.ok(!consoleErrOnly.text.includes("compat-log-ok"), "onlyErrors must exclude console.log");

  const netNoStatic = await ok("browser_network_requests", { includeStatic: false });
  assert.match(netNoStatic.text, /\/api\/status/);
  assert.ok(!netNoStatic.text.includes("/pixel.png"), "includeStatic=false excludes png images");
  assert.ok(!netNoStatic.text.includes("/style.css"), "includeStatic=false excludes stylesheets");
  const netWithStatic = await ok("browser_network_requests", { includeStatic: true });
  assert.match(netWithStatic.text, /\/style\.css/);
  passed("browser_console_messages and browser_network_requests (including includeStatic filter)");

  // 9. browser_resize, browser_take_screenshot, browser_pdf_save
  const resized = await ok("browser_resize", { width: 640, height: 480 });
  assert.match(resized.text, /Resized viewport to 640x480 px/);
  const shotPath = path.join(dataRoot, "compat-shot.png");
  const shot = await ok("browser_take_screenshot", { filename: shotPath });
  assert.equal(shot.images.length, 1);
  assert.equal(shot.images[0]?.mimeType, "image/png");
  assert.match(shot.text, /640x480 px PNG/);
  assert.ok(statSync(shotPath).size > 500, "screenshot saved to filename");

  const pdfExplicit = path.join(dataRoot, "compat.pdf");
  const pdf1 = await ok("browser_pdf_save", { filename: pdfExplicit });
  assert.match(pdf1.text, /Saved PDF of .* to .*compat\.pdf/);
  assert.match(readFileSync(pdfExplicit).subarray(0, 8).toString("latin1"), /^%PDF-1\.\d/);
  const pdfDefault = await ok("browser_pdf_save");
  const autoPdfMatch = /Saved PDF of .* to (.+\.pdf) \(/.exec(pdfDefault.text);
  assert.ok(autoPdfMatch?.[1] && existsSync(autoPdfMatch[1]), `expected auto PDF path in: ${pdfDefault.text}`);
  rmSync(autoPdfMatch[1], { force: true });
  passed("browser_resize, browser_take_screenshot, and browser_pdf_save (explicit & default temp path)");

  // 10. browser_type, browser_press_key, browser_select_option, browser_fill_form, browser_navigate_back
  const userRef = findRef(nav.text, /textbox: Username/);
  const optRef = findRef(nav.text, /checkbox: Subscribe/);
  const planRef = findRef(nav.text, /select: plan/);
  const volRef = findRef(nav.text, /slider\(range\): Volume/);
  const submitRef = findRef(nav.text, /button: Submit Form/);

  await ok("browser_type", { ref: userRef, text: "alice" });
  await ok("browser_press_key", { key: "Backspace" });
  await ok("browser_select_option", { ref: planRef, values: ["Pro"] });
  assert.equal((await ok("browser_evaluate", { function: "(el) => el.value", ref: userRef })).text, "alic");

  const filled = await ok("browser_fill_form", {
    fields: [
      { name: "Username", type: "textbox", ref: userRef, value: "bob" },
      { name: "Subscribe", type: "checkbox", ref: optRef, value: "true" },
      { name: "Plan", type: "combobox", ref: planRef, value: "Pro" },
      { name: "Volume", type: "slider", ref: volRef, value: "80" }
    ]
  });
  assert.match(filled.text, /Filled 4 fields/);
  const submitted = await ok("browser_click", { ref: submitRef });
  assert.match(submitted.text, /Page: Submitted/);
  assert.match(submitted.text, /user=bob;opt=on;plan=pro;vol=80/);
  const back = await ok("browser_navigate_back");
  assert.match(back.text, /Page: Compat Home/);
  passed("browser_type, browser_press_key, browser_select_option, browser_fill_form (incl. slider), and browser_navigate_back");

  // 11. browser_tabs (list / new / select / close with 0-based index)
  const list1 = await ok("browser_tabs", { action: "list" });
  assert.match(list1.text, /- 0: \(current\)/);
  const created = await ok("browser_tabs", { action: "new" });
  assert.match(created.text, /- 1: \(current\)/);
  await ok("browser_navigate", { url: `${base}/second` });
  const selected0 = await ok("browser_tabs", { action: "select", index: 0 });
  assert.match(selected0.text, /Selected tab 0/);
  assert.match(selected0.text, /Page: Compat Home/);
  const selected1 = await ok("browser_tabs", { action: "select", index: 1 });
  assert.match(selected1.text, /Page: Second Compat Page/);
  const closed1 = await ok("browser_tabs", { action: "close", index: 1 });
  assert.match(closed1.text, /Closed tab 1/);
  const listAfter = await ok("browser_tabs", { action: "list" });
  assert.match(listAfter.text, /Open tabs \(1\)/);
  passed("browser_tabs supports list, new, select, and close with 0-based numeric indices");

  // 12. browser_close
  const closedBrowser = await ok("browser_close");
  assert.match(closedBrowser.text, /Closed the browser/);
  const listIdle = await ok("browser_tabs", { action: "list" });
  assert.match(listIdle.text, /No open tabs/);
  passed("browser_close stops Feather cleanly");

  await client.close();

  // 13. Quick verification of FEATHER_MCP_COMPAT=playwright env var and --compat both
  const envClient = new Client({ name: "feather-mcp-compat-env", version: "1.0.0" });
  const envTransport = new StdioClientTransport({
    command: process.execPath,
    args: ["dist/index.js"],
    env: { ...getDefaultEnvironment(), FEATHER_MCP_COMPAT: "playwright", FEATHER_MCP_DATA_ROOT: dataRoot },
    stderr: "inherit"
  });
  await envClient.connect(envTransport);
  const envTools = (await envClient.listTools()).tools.map(t => t.name).sort();
  assert.deepEqual(envTools, EXPECTED_COMPAT_TOOLS);
  await envClient.close();

  const bothClient = new Client({ name: "feather-mcp-compat-both", version: "1.0.0" });
  const bothTransport = new StdioClientTransport({
    command: process.execPath,
    args: ["dist/index.js", "--compat=both"],
    env: { ...getDefaultEnvironment(), FEATHER_MCP_DATA_ROOT: dataRoot },
    stderr: "inherit"
  });
  await bothClient.connect(bothTransport);
  const bothTools = (await bothClient.listTools()).tools.map(t => t.name);
  assert.equal(bothTools.length, 37 + 21, `expected 58 tools in --compat both, got ${bothTools.length}`);
  assert.ok(bothTools.includes("feather_navigate") && bothTools.includes("browser_navigate"));
  await bothClient.close();
  passed("FEATHER_MCP_COMPAT=playwright (21 tools) and --compat=both (58 tools) both work");

  console.error(`\nCompat smoke test passed (${step} checks).`);
} catch (error) {
  console.error(`\nCompat smoke test FAILED after ${step} passing checks:\n${error instanceof Error ? (error.stack ?? error.message) : String(error)}`);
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
