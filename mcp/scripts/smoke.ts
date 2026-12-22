/**
 * Self-check: starts the built server over stdio, drives a real headless
 * Feather through every tool against pages served from this script, and exits
 * non-zero on the first failure.
 *
 * Run with: npm run build && npm run smoke
 */
import { strict as assert } from "node:assert";
import { execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import zlib from "node:zlib";

import { Client } from "@modelcontextprotocol/client";
import { getDefaultEnvironment, StdioClientTransport } from "@modelcontextprotocol/client/stdio";

const EXPECTED_TOOLS = [
  "feather_clear_cookies",
  "feather_click",
  "feather_close_tab",
  "feather_console_messages",
  "feather_delete_cookies",
  "feather_drag",
  "feather_emulate",
  "feather_evaluate",
  "feather_fill_form",
  "feather_get_console_message",
  "feather_get_cookies",
  "feather_get_network_request",
  "feather_get_styles",
  "feather_go_back",
  "feather_go_forward",
  "feather_handle_dialog",
  "feather_heap_snapshot",
  "feather_hover",
  "feather_list_tabs",
  "feather_mock_network",
  "feather_mouse",
  "feather_navigate",
  "feather_network_requests",
  "feather_new_tab",
  "feather_pdf",
  "feather_performance_insights",
  "feather_press_key",
  "feather_reload",
  "feather_resize",
  "feather_screenshot",
  "feather_scroll",
  "feather_select_option",
  "feather_select_tab",
  "feather_set_content",
  "feather_set_cookie",
  "feather_set_headers",
  "feather_snapshot",
  "feather_status",
  "feather_stop",
  "feather_storage",
  "feather_trace_start",
  "feather_trace_stop",
  "feather_type",
  "feather_upload_file",
  "feather_verify",
  "feather_wait_for"
];

// ---- Pages under test -------------------------------------------------------

const HOME = `<!doctype html><html><head><title>Feather MCP test page</title></head><body style="margin:0">
<h1>Test shop</h1>
<nav aria-label="Main"><ul><li><a href="/page2">Second page</a></li><li><a href="/cookie">Cookie page</a></li></ul></nav>
<form action="/result" method="get">
  <label for="q">Query</label> <input id="q" name="q" placeholder="Search">
  <label><input type="checkbox" id="agree" name="agree"> I agree</label>
  <select id="size" name="size"><option value="s">Small</option><option value="m" selected>Medium</option><option value="l">Large</option></select>
  <textarea id="notes" name="notes"></textarea>
  <input type="password" id="pw" name="pw">
  <button id="go" type="submit">Go</button>
</form>
<p>Plain paragraph with an <a href="/page2?from=inline">inline link</a> in it.</p>
<p><a href="https://no-such-host.invalid/gone">Dead link</a></p>
<table><tr><th>Name</th><th>Qty</th></tr><tr><td>Apple</td><td>3</td></tr></table>
<div style="display:none">SECRET HIDDEN TEXT</div>
<div id="later">waiting</div>
<div id="fetched">not fetched</div>
<button id="counter" onclick="this.textContent = 'Count ' + (++window.clicks)">Count 0</button>
<input id="keys" placeholder="Keys">
<div style="height:2600px">spacer</div>
<button id="far" onclick="document.getElementById('far-out').textContent = 'far button pressed'">Far button</button>
<div id="far-out">far button idle</div>
<script>
  window.clicks = 0;
  setTimeout(function () { document.getElementById('later').textContent = 'timer content ready'; }, 400);
  fetch('/api').then(function (r) { return r.text(); }).then(function (t) { document.getElementById('fetched').textContent = t; });
</script>
</body></html>`;

/**
 * Feather measures a page for script without its images, so an image with no
 * width/height makes script geometry disagree with what is painted: here
 * everything below the image is drawn 420 px lower than getBoundingClientRect
 * says. The decoy is drawn exactly where script geometry puts the real button.
 */
const SHIFTED = `<!doctype html><html><head><title>Shifted page</title></head><body style="margin:0">
<p>Above the image.</p>
<img src="/tall.png" alt="tall banner">
<p><button id="real" onclick="document.getElementById('out').textContent = 'real pressed ' + (++window.realCount)">Real button</button></p>
<p><a href="/page2?from=shifted">Shifted link</a></p>
<p><a href="https://no-such-host.invalid/gone">Dead link</a></p>
<p><label for="note">Note</label> <input id="note" name="note"></p>
<p id="out">nothing pressed</p>
<button id="decoy" style="position:absolute;left:0;top:78px;width:300px;height:40px" onclick="document.getElementById('out').textContent = 'DECOY PRESSED'">Decoy</button>
<script>window.realCount = 0;</script>
</body></html>`;

/** A plain grey PNG of the given size. */
function png(width: number, height: number): Buffer {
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
  header.writeUInt32BE(width, 0);
  header.writeUInt32BE(height, 4);
  header[8] = 8; // bits per channel
  header[9] = 2; // RGB
  const row = Buffer.alloc(1 + width * 3, 0x99);
  row[0] = 0;
  const pixels = Buffer.concat(Array.from({ length: height }, () => row));
  return Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), chunk("IHDR", header), chunk("IDAT", zlib.deflateSync(pixels)), chunk("IEND", Buffer.alloc(0))]);
}

/**
 * A big page with one endless CSS animation. While an animation runs, Feather
 * restyles the whole page for every style read, which without care makes
 * reading this page take minutes.
 */
const animatedPage = (): string => {
  const items: string[] = [];
  for (let i = 1; i <= 2500; i++) items.push(`<li><a href="/page2?item=${i}">Item ${i}</a> <span class="${i % 50 === 0 ? "gone" : "kept"}">detail ${i}</span></li>`);
  return `<!doctype html><title>Animated page</title><style>@keyframes pulse { from { opacity: 1 } to { opacity: 0.2 } } #dot { animation: pulse 2s infinite alternate; width: 10px; height: 10px; background: red } .gone { display: none }</style><h1>Animated</h1><div id="dot"></div><ul>${items.join("")}</ul><button id="after">After the list</button>`;
};

const longPage = (): string => {
  const paragraphs: string[] = [];
  for (let i = 1; i <= 400; i++) paragraphs.push(`<p>Paragraph ${i}: ${"lorem ipsum dolor sit amet ".repeat(4)}${i === 377 ? "NEEDLE-IN-HAYSTACK" : ""}</p>`);
  return `<!doctype html><title>Long page</title><h1>Long</h1>${paragraphs.join("")}`;
};

const INTERACT = `<!doctype html><html><head><title>Interact page</title></head><body style="margin:16px">
<h1>Interactions</h1>
<button id="hover-btn" onmouseenter="document.getElementById('hover-out').textContent = 'hovered!'">Hover me</button>
<div id="hover-out">not hovered</div>

<div id="drag-src" draggable="true" style="width:120px;height:40px;background:#ddd">Drag Item</div>
<div id="drop-zone" style="width:180px;height:60px;background:#eef;margin-top:8px">Drop Zone</div>
<div id="drop-out">not dropped</div>

<p><label for="upload">Upload file</label> <input type="file" id="upload"></p>
<div id="upload-out">no file</div>

<form id="batch" action="/result" method="get">
  <label for="bq">Batch query</label> <input id="bq" name="q">
  <label><input type="checkbox" id="bagree" name="agree"> Batch agree</label>
  <select id="bsize" name="size"><option value="s">Small</option><option value="l">Large</option></select>
  <button type="submit">Send batch</button>
</form>

<script>
  var dragSrc = document.getElementById('drag-src');
  var dropZone = document.getElementById('drop-zone');
  dragSrc.addEventListener('dragstart', function (e) {
    if (e.dataTransfer) e.dataTransfer.setData('text/plain', 'feather-payload');
  });
  dropZone.addEventListener('dragover', function (e) { e.preventDefault(); });
  dropZone.addEventListener('drop', function (e) {
    e.preventDefault();
    var payload = e.dataTransfer ? e.dataTransfer.getData('text/plain') : 'none';
    document.getElementById('drop-out').textContent = 'dropped: ' + payload;
  });
  document.getElementById('upload').addEventListener('change', function (e) {
    var f = e.target.files && e.target.files[0];
    if (!f) { document.getElementById('upload-out').textContent = 'empty'; return; }
    var summary = f.name + '|' + f.size + '|' + f.type;
    if (typeof f.text === 'function') {
      f.text().then(function (txt) {
        document.getElementById('upload-out').textContent = summary + '|' + txt;
      });
    } else {
      document.getElementById('upload-out').textContent = summary;
    }
  });
</script>
</body></html>`;

const DIALOGS_AND_LOGS = `<!doctype html><html><head><title>Diagnostics page</title></head><body>
<h1>Diagnostics</h1>
<button id="btn-alert" onclick="window.alert('hello alert')">Trigger alert</button>
<button id="btn-confirm" onclick="document.getElementById('confirm-out').textContent = 'confirm=' + String(window.confirm('proceed?'))">Trigger confirm</button>
<button id="btn-prompt" onclick="document.getElementById('prompt-out').textContent = 'prompt=' + String(window.prompt('your name?', 'guest'))">Trigger prompt</button>
<div id="confirm-out">confirm=none</div>
<div id="prompt-out">prompt=none</div>
<script>
  console.log('startup-log', 42);
  console.warn('startup-warn');
  console.error('startup-err');
  fetch('/api').then(function (r) { return r.text(); });
  fetch('/missing-sub');
</script>
</body></html>`;

const IFRAME_HOST = `<!doctype html><html><head><title>Iframe host</title></head><body>
<h1>Host Page</h1>
<iframe id="child" src="/iframe-child" width="400" height="200"></iframe>
</body></html>`;

const IFRAME_CHILD = `<!doctype html><html><head><title>Iframe child</title></head><body>
<p>Inside frame</p>
<button id="frame-btn" onclick="document.getElementById('frame-out').textContent = 'frame button clicked'">Frame Button</button>
<p id="frame-out">frame idle</p>
</body></html>`;

const web = http.createServer((req, res) => {
  const url = new URL(req.url ?? "/", "http://127.0.0.1");
  const html = (body: string, headers: Record<string, string> = {}): void => {
    res.writeHead(200, { "Content-Type": "text/html; charset=utf-8", ...headers });
    res.end(body);
  };
  if (url.pathname === "/") html(HOME);
  else if (url.pathname === "/page2") html(`<!doctype html><title>Second page</title><h1>Second page</h1><p>from=${url.searchParams.get("from") ?? "nav"}</p><a href="/">Home</a>`);
  else if (url.pathname === "/result") html(`<!doctype html><title>Results</title><h1>Results</h1><p id="echo">q=${url.searchParams.get("q")};agree=${url.searchParams.get("agree")};size=${url.searchParams.get("size")}</p>`);
  else if (url.pathname === "/cookie") html("<!doctype html><title>Cookie page</title><p>cookie set</p>", { "Set-Cookie": "smoke_session=abc123; Path=/; HttpOnly" });
  else if (url.pathname === "/long") html(longPage());
  else if (url.pathname === "/animated") html(animatedPage());
  else if (url.pathname === "/shifted") html(SHIFTED);
  else if (url.pathname === "/interact") html(INTERACT);
  else if (url.pathname === "/dialogs") html(DIALOGS_AND_LOGS);
  else if (url.pathname === "/iframe-host") html(IFRAME_HOST);
  else if (url.pathname === "/iframe-child") html(IFRAME_CHILD);
  else if (url.pathname === "/echo-headers") {
    res.writeHead(200, { "Content-Type": "application/json" });
    res.end(
      JSON.stringify({
        xFeatherTest: req.headers["x-feather-test"] ?? null,
        authorization: req.headers["authorization"] ?? null
      })
    );
  }
  else if (url.pathname === "/tall.png") {
    res.writeHead(200, { "Content-Type": "image/png" });
    res.end(png(40, 420));
  } else if (url.pathname === "/post") {
    // Posts back to its own address: a new page each time, at an unchanged URL.
    let body = "";
    req.on("data", chunk => (body += String(chunk)));
    req.on("end", () => {
      const said = new URLSearchParams(body).get("say") ?? "";
      html(`<!doctype html><title>Post page</title><h1>Post page</h1><p id="got">${req.method === "POST" ? `posted: ${said}` : "nothing posted yet"}</p><form method="post" action="/post"><input name="say" aria-label="Say"><button type="submit">Post it</button></form>`);
    });
  }
  else if (url.pathname === "/api") {
    res.writeHead(200, { "Content-Type": "text/plain" });
    res.end("fetched from api");
  } else if (url.pathname === "/slow") setTimeout(() => html("<title>Slow</title>slow"), 4000);
  else {
    res.writeHead(404, { "Content-Type": "text/html" });
    res.end("<title>Not found</title>missing");
  }
});
await new Promise<void>(resolve => web.listen(0, "127.0.0.1", resolve));
const base = `http://127.0.0.1:${(web.address() as AddressInfo).port}`;

// ---- Client -----------------------------------------------------------------

const dataRoot = mkdtempSync(path.join(os.tmpdir(), "feather-mcp-smoke-"));
const client = new Client({ name: "feather-mcp-smoke", version: "1.0.0" });
const transport = new StdioClientTransport({
  command: process.execPath,
  args: ["dist/index.js"],
  env: { ...getDefaultEnvironment(), FEATHER_MCP_DATA_ROOT: dataRoot, ...(process.env.FEATHER_BIN ? { FEATHER_BIN: process.env.FEATHER_BIN } : {}),
    ...(process.env.FEATHER_NO_SANDBOX ? { FEATHER_NO_SANDBOX: process.env.FEATHER_NO_SANDBOX } : {}) },
  stderr: "inherit"
});
await client.connect(transport);

interface Called {
  text: string;
  isError: boolean;
  images: Array<{ data: string; mimeType: string }>;
  structured: Record<string, unknown> | undefined;
}

async function call(name: string, args: Record<string, unknown> = {}): Promise<Called> {
  const started = Date.now();
  const result = await client.callTool({ name, arguments: args });
  const content = (result.content ?? []) as Array<{ type: string; text?: string; data?: string; mimeType?: string }>;
  const text = content.filter(part => part.type === "text").map(part => part.text ?? "").join("\n");
  const images = content.filter(part => part.type === "image").map(part => ({ data: part.data ?? "", mimeType: part.mimeType ?? "" }));
  if (process.env.SMOKE_VERBOSE) console.error(`\n=== ${name} ${JSON.stringify(args)} [${Date.now() - started} ms]${result.isError ? " ERROR" : ""}\n${text}`);
  return { text, isError: result.isError === true, images, structured: result.structuredContent as Record<string, unknown> | undefined };
}

async function ok(name: string, args: Record<string, unknown> = {}): Promise<Called> {
  const result = await call(name, args);
  assert.ok(!result.isError, `${name} failed: ${result.text}`);
  return result;
}

async function fails(name: string, args: Record<string, unknown>, pattern: RegExp): Promise<void> {
  const result = await call(name, args);
  assert.ok(result.isError, `${name} ${JSON.stringify(args)} should have failed but returned: ${result.text}`);
  assert.match(result.text, pattern);
}

let step = 0;
function passed(what: string): void {
  console.error(`  ok ${++step} - ${what}`);
}

function featherPids(): number[] {
  if (process.platform === "win32") {
    const listed = execFileSync("tasklist", ["/FI", "IMAGENAME eq feather.exe", "/FO", "CSV", "/NH"], { encoding: "utf8", windowsHide: true });
    return listed.split(/\r?\n/).map(line => Number(line.split('","')[1])).filter(Number.isInteger);
  }
  const listed = execFileSync("ps", ["-eo", "pid=,comm="], { encoding: "utf8" });
  const pids: number[] = [];
  for (const line of listed.split(/\r?\n/)) {
    const match = /^\s*(\d+)\s+(.+?)\s*$/.exec(line);
    if (!match) continue;
    const pid = Number(match[1]);
    const comm = match[2] ?? "";
    if (Number.isInteger(pid) && path.basename(comm) === "feather") pids.push(pid);
  }
  return pids;
}

function forceKill(pid: number): void {
  if (process.platform === "win32") {
    execFileSync("taskkill", ["/PID", String(pid), "/T", "/F"], { windowsHide: true, stdio: "ignore" });
  } else {
    try {
      process.kill(-pid, "SIGKILL");
    } catch {
      try {
        process.kill(pid, "SIGKILL");
      } catch {
        // Already gone.
      }
    }
  }
}

// Any Feather already running (the person's own browser) must come through this untouched.
const bystanders = featherPids();

try {
  // ---- Before Feather starts ----
  const { tools } = await client.listTools();
  assert.deepEqual(tools.map(tool => tool.name).sort(), EXPECTED_TOOLS);
  for (const tool of tools) {
    assert.ok(tool.title, `${tool.name} has no title`);
    assert.ok((tool.description ?? "").length > 60, `${tool.name} has a thin description`);
    assert.ok(tool.annotations, `${tool.name} has no annotations`);
  }
  passed(`lists ${EXPECTED_TOOLS.length} tools, each with title, description and annotations`);

  const idle = await ok("feather_status");
  assert.match(idle.text, /not running/);
  assert.match((await ok("feather_list_tabs")).text, /not running/);
  assert.match((await ok("feather_stop")).text, /was not running/);
  passed("status, list_tabs and stop do not start Feather");

  // ---- Opening and reading ----
  const home = await ok("feather_navigate", { url: base });
  assert.match(home.text, /Page: Feather MCP test page/);
  assert.match(home.text, /# Test shop/);
  assert.match(home.text, /--- navigation: Main ---/);
  assert.match(home.text, /- \[Second page\]\(e\d+\)/);
  assert.match(home.text, /\[textbox: Query\]\(e\d+\)/);
  assert.match(home.text, /\[checkbox: I agree \(unchecked\)\]\(e\d+\)/);
  assert.match(home.text, /\[select: size = "Medium"\]\(e\d+\)/);
  assert.match(home.text, /\[button: Go\]\(e\d+\)/);
  assert.match(home.text, /Plain paragraph with an \[inline link\]\(e\d+\) in it\./);
  assert.match(home.text, /\| Name \| Qty \|/);
  assert.ok(!home.text.includes("SECRET HIDDEN TEXT"), "hidden text must not be in the outline");
  passed("navigate returns a readable outline with controls marked");

  const status = await ok("feather_status", { response_format: "json" });
  assert.equal(status.structured?.running, true);
  const featherPid = status.structured?.pid as number;
  assert.ok(featherPids().includes(featherPid), "status reports a live feather.exe pid");
  assert.match(String(status.structured?.cdpEndpoint), /^ws:\/\/(?:127\.0\.0\.1|localhost|\[::1\]):\d+\/devtools\/browser\//);
  assert.ok(String(status.structured?.profileDir).startsWith(dataRoot), "profile lives under the data root");
  const memory = status.structured?.memory as { totalBytes: number } | undefined;
  assert.ok(memory && memory.totalBytes > 1_000_000, "status reports memory use");
  assert.match((await ok("feather_status")).text, /Feather is running: \S+, process \d+/);
  passed(`status reports the running engine (${(memory.totalBytes / 1048576).toFixed(1)} MB for one tab)`);

  // ---- Timers and fetch only run during tool calls ----
  const waited = await ok("feather_wait_for", { text: "timer content ready", timeout_ms: 5000 });
  assert.match(waited.text, /Found after \d+ ms/);
  assert.match((await ok("feather_snapshot", { contains: "fetched" })).text, /fetched from api/);
  await fails("feather_wait_for", { text: "a", selector: "b" }, /at most one/);
  const timedOut = await ok("feather_wait_for", { text: "this text never appears", timeout_ms: 400 });
  assert.match(timedOut.text, /Timed out after/);
  assert.match((await ok("feather_wait_for", { selector: "#far" })).text, /Found after/);
  assert.match((await ok("feather_wait_for", { text_gone: "waiting", timeout_ms: 2000 })).text, /Found after/);
  passed("wait_for sees timer- and fetch-driven content, and times out cleanly");

  // ---- Snapshot variants ----
  const controls = await ok("feather_snapshot", { mode: "controls" });
  assert.match(controls.text, /e\d+ link "Second page" -> http:\/\/127\.0\.0\.1:\d+\/page2/);
  assert.match(controls.text, /e\d+ select "size" = "Medium" options: Small \| Medium \| Large/);
  const scoped = await ok("feather_snapshot", { selector: "nav" });
  assert.match(scoped.text, /Second page/);
  assert.ok(!scoped.text.includes("Plain paragraph"), "selector limits the outline");
  const asJson = await ok("feather_snapshot", { response_format: "json", mode: "controls" });
  assert.equal(asJson.structured?.title, "Feather MCP test page");
  assert.ok(Array.isArray(asJson.structured?.controls) && (asJson.structured.controls as unknown[]).length >= 8);
  await fails("feather_snapshot", { selector: "#nope" }, /No element matches selector #nope/);
  await fails("feather_snapshot", { selector: "a[[" }, /Invalid CSS selector/);
  passed("snapshot modes: controls, selector, json, and selector errors");

  // ---- Clicking ----
  await fails("feather_click", { ref: "e99999" }, /No element has ref e99999.*feather_snapshot/s);
  await fails("feather_click", { label: "No such thing anywhere" }, /No link, button or field is labelled/);
  await fails("feather_click", {}, /exactly one of ref, selector or label/);
  await fails("feather_click", { ref: "e1", label: "x" }, /exactly one of ref, selector or label/);
  await fails("feather_click", { ref: "banana" }, /Refs look like/);
  await fails("feather_click", { label: "Dead link" }, /Clicked link "Dead link", but the page that should have opened could not be loaded: .*still shows the page it was on/s);
  assert.equal((await ok("feather_evaluate", { code: "document.title" })).text, "Feather MCP test page");
  passed("click errors say how to recover; a link to an unreachable site reports the failed load");

  const counted = await ok("feather_click", { label: "Count 0" });
  assert.match(counted.text, /Clicked button "Count 0" \(e\d+\)/);
  assert.match((await ok("feather_snapshot", { contains: "Count" })).text, /\[button: Count 1\]/);
  await ok("feather_click", { selector: "#counter", double: true });
  assert.match((await ok("feather_snapshot", { contains: "Count" })).text, /\[button: Count 3\]/);
  passed("click by label and selector; double click presses twice");

  const ticked = await ok("feather_click", { label: "I agree" });
  assert.match(ticked.text, /Clicked/);
  assert.match((await ok("feather_snapshot", { contains: "I agree" })).text, /\[checkbox: I agree \(checked\)\]/);
  passed("clicking a checkbox ticks it");

  // The far button is 2600 px down: it must be scrolled into view, then hit by a real pointer.
  const far = await ok("feather_click", { label: "Far button" });
  assert.ok(!/from script/.test(far.text), `far click should use a real pointer: ${far.text}`);
  assert.match((await ok("feather_snapshot", { contains: "far button" })).text, /far button pressed/);
  passed("click scrolls a far-away element into view and hits it with the pointer");

  // ---- Scrolling ----
  const top = await ok("feather_scroll", { direction: "top" });
  assert.match(top.text, /at the top of \d+ px/);
  const down = await ok("feather_scroll", { direction: "down", pages: 2 });
  assert.match(down.text, /Scrolled from 0 px to \d+ px/);
  const toElement = await ok("feather_scroll", { selector: "#far" });
  assert.match(toElement.text, /button "Far button" is in view\./);
  assert.match((await ok("feather_scroll", { direction: "bottom" })).text, /at the bottom of|did not move/);
  await ok("feather_scroll", { direction: "top" });
  // After scrolling about, a click near the top must still land where it should.
  await ok("feather_click", { selector: "#counter" });
  assert.match((await ok("feather_snapshot", { contains: "Count" })).text, /\[button: Count 4\]/);
  passed("scroll by screens, to an element and to the ends; clicks stay accurate afterwards");

  // ---- Typing, keys, select, submit ----
  const typed = await ok("feather_type", { label: "Query", text: "feather engine" });
  assert.match(typed.text, /Typed into textbox "Query" = "feather engine"/);
  const appended = await ok("feather_type", { selector: "#q", text: " rocks", clear: false });
  assert.match(appended.text, /= "feather engine rocks"/);
  const secret = await ok("feather_type", { selector: "#pw", text: "hunter2" });
  assert.ok(!secret.text.includes("hunter2"), "password values must be masked");
  await ok("feather_type", { selector: "#notes", text: "line one" });
  await fails("feather_type", { label: "Go", text: "x" }, /is not a text field/);
  passed("type replaces, appends, masks passwords and rejects non-fields");

  await ok("feather_type", { selector: "#keys", text: "abc" });
  await ok("feather_press_key", { key: "Backspace" });
  await ok("feather_press_key", { key: "d" });
  assert.match((await ok("feather_evaluate", { code: "document.getElementById('keys').value" })).text, /^abd$/);
  await fails("feather_press_key", { key: "Hyper+Q" }, /Unknown modifier/);
  await fails("feather_press_key", { key: "NotAKey" }, /Unknown key/);
  passed("press_key edits the focused field and rejects unknown keys");

  const chosen = await ok("feather_select_option", { selector: "#size", option: "large" });
  assert.match(chosen.text, /select "size" = "Large"/);
  assert.match((await ok("feather_select_option", { label: "size", index: 0 })).text, /= "Small"/);
  await fails("feather_select_option", { selector: "#size", option: "Huge" }, /No such option\. Available: Small \| Medium \| Large/);
  await fails("feather_select_option", { selector: "#q", option: "x" }, /is not a <select> list/);
  await fails("feather_select_option", { selector: "#size" }, /either option .* or index/);
  await ok("feather_select_option", { selector: "#size", option: "l" });
  passed("select_option by text, index and value, with helpful errors");

  const submitted = await ok("feather_type", { selector: "#q", text: "rust engine", submit: true });
  assert.match(submitted.text, /The tab is now at a different address/);
  assert.match(submitted.text, /Page: Results/);
  assert.match(submitted.text, /q=rust engine;agree=on;size=l/);
  passed("type with submit sends the form and returns the new page");

  // ---- History ----
  const back = await ok("feather_go_back");
  assert.match(back.text, /Went back one page/);
  assert.match(back.text, /Page: Feather MCP test page/);
  assert.match((await ok("feather_go_forward")).text, /Page: Results/);
  await fails("feather_go_forward", {}, /no later page/);
  await ok("feather_go_back");
  await fails("feather_go_back", {}, /no earlier page/);
  assert.match((await ok("feather_reload", { include_snapshot: true })).text, /Reloaded the page[\s\S]*# Test shop/);
  const followed = await ok("feather_click", { label: "inline link" });
  assert.match(followed.text, /Page: Second page[\s\S]*from=inline/);
  await ok("feather_go_back");
  passed("back, forward and reload; following a link returns the new page");

  // ---- Evaluate ----
  assert.equal((await ok("feather_evaluate", { code: "6 * 7" })).text, "42");
  assert.equal((await ok("feather_evaluate", { code: "document.title" })).text, "Feather MCP test page");
  assert.deepEqual(JSON.parse((await ok("feather_evaluate", { code: "({a: 1, b: [true, null]})" })).text), { a: 1, b: [true, null] });
  assert.match((await ok("feather_evaluate", { code: "document.querySelector('#go')" })).text, /button "Go" \(ref e\d+\)/);
  assert.match((await ok("feather_evaluate", { code: "document.querySelectorAll('nav a')" })).text, /0: link "Second page" \(ref e\d+\)\n1: link "Cookie page"/);
  assert.equal((await ok("feather_evaluate", { code: "new Promise(function (resolve) { setTimeout(function () { resolve('later value'); }, 300); })" })).text, "later value");
  assert.equal((await ok("feather_evaluate", { code: "fetch('/api').then(function (r) { return r.text(); })" })).text, "fetched from api");
  assert.equal((await ok("feather_evaluate", { code: "void 0" })).text, "undefined");
  await fails("feather_evaluate", { code: "null.nothing" }, /The code threw: TypeError/);
  await fails("feather_evaluate", { code: "new Promise(function () {})", timeout_ms: 300 }, /did not settle within/);
  passed("evaluate returns values, JSON, elements, lists and settled promises; reports throws and timeouts");

  // ---- Screenshots ----
  const shot = await ok("feather_screenshot");
  assert.equal(shot.images.length, 1);
  assert.equal(shot.images[0]?.mimeType, "image/png");
  assert.equal(Buffer.from(shot.images[0]?.data ?? "", "base64").subarray(1, 4).toString(), "PNG");
  const defaultDimsMatch = /(\d+x\d+) px PNG/.exec(shot.text);
  assert.ok(defaultDimsMatch?.[1], `screenshot should report dimensions: ${shot.text}`);
  const defaultDims = defaultDimsMatch[1];
  const defaultWidth = defaultDims.split("x")[0];
  const shotPath = path.join(dataRoot, "full.png");
  const full = await ok("feather_screenshot", { full_page: true, save_to: shotPath });
  assert.match(full.text, new RegExp(`${defaultWidth}x(\\d{4}) px PNG`));
  assert.ok(statSync(shotPath).size > 1000, "full-page screenshot was saved");
  await fails("feather_screenshot", { save_to: shotPath }, /already exists and will not be overwritten/);
  await fails("feather_screenshot", { save_to: "relative.png" }, /must be an absolute path/);
  await fails("feather_screenshot", { save_to: path.join(dataRoot, "shot.jpg") }, /must end in \.png/);
  // The viewport must be back to normal after a full-page capture.
  assert.match((await ok("feather_screenshot")).text, new RegExp(`${defaultDims} px PNG`));
  passed("screenshots: viewport, full page, saved to file, refusing to overwrite");

  // ---- A page whose painted layout differs from its script geometry ----
  await ok("feather_navigate", { url: `${base}/shifted` });
  const realClick = await ok("feather_click", { label: "Real button" });
  assert.match((await ok("feather_snapshot", { contains: "pressed" })).text, /real pressed 1/, `the real button, not the decoy, must be pressed: ${realClick.text}`);
  await ok("feather_click", { selector: "#real", double: true });
  assert.match((await ok("feather_snapshot", { contains: "pressed" })).text, /real pressed 3/);
  const shiftedType = await ok("feather_type", { label: "Note", text: "typed below the image" });
  assert.match(shiftedType.text, /= "typed below the image"/);
  assert.match((await ok("feather_snapshot", { contains: "pressed" })).text, /real pressed 3/, "typing must not press anything");
  // Clicking a dead link below an unsized image surfaces the navigation load error and preserves the current page.
  await fails("feather_click", { label: "Dead link" }, /could not be loaded.*still shows the page it was on/i);
  const shiftedScroll = await ok("feather_scroll", { label: "Shifted link" });
  assert.match(shiftedScroll.text, /is in view\.|could not be confirmed in view/);
  const shiftedLink = await ok("feather_click", { label: "Shifted link" });
  assert.match(shiftedLink.text, /Page: Second page[\s\S]*from=shifted/);
  passed("clicks and typing reach the right element below an unsized image, and dead links report errors");

  // ---- A page with a running animation ----
  const animatedStart = Date.now();
  const animated = await ok("feather_navigate", { url: `${base}/animated` });
  assert.match(animated.text, /2501 controls/);
  assert.ok(!/may include menus/.test(animated.text), "hidden parts must still be filtered on an animated page");
  const hiddenDetail = await ok("feather_snapshot", { contains: "[Item 50]" });
  assert.match(hiddenDetail.text, /\[Item 50\]\(e\d+\)$/m, "text hidden by CSS stays out of the outline");
  assert.match((await ok("feather_snapshot", { contains: "[Item 49]" })).text, /detail 49/);
  await ok("feather_click", { label: "After the list" });
  assert.match((await ok("feather_wait_for", { text: "Item 2500" })).text, /Found after/);
  const animatedTook = Date.now() - animatedStart;
  assert.ok(animatedTook < 20_000, `reading and using an animated page took ${animatedTook} ms`);
  assert.equal((await ok("feather_evaluate", { code: "document.getAnimations().map(function (a) { return a.playState; }).join()" })).text, "running");
  passed(`a large page with an endless animation is read at normal speed (${animatedTook} ms for six calls), and the animation is left running`);

  // ---- A form that posts back to its own address ----
  await ok("feather_navigate", { url: `${base}/post`, include_snapshot: false });
  const posted = await ok("feather_type", { label: "Say", text: "hello post", submit: true });
  assert.match(posted.text, /A new page loaded at the same address\./);
  assert.match(posted.text, /posted: hello post/);
  const postedAgain = await ok("feather_click", { label: "Post it" });
  assert.match(postedAgain.text, /A new page loaded at the same address\.[\s\S]*posted:/);
  const noChange = await ok("feather_click", { selector: "h1" });
  assert.ok(!/new page loaded|different address/.test(noChange.text), "a click that loads nothing must not claim a page change");
  passed("a form posting to its own address is reported as a new page, with its outline");

  // ---- Long pages: paging and search ----
  const long = await ok("feather_navigate", { url: `${base}/long` });
  assert.match(long.text, /more lines?: call feather_snapshot with offset=(\d+)/);
  const firstPart = await ok("feather_snapshot", { max_chars: 3000 });
  const nextOffset = Number(/More: call again with offset=(\d+)/.exec(firstPart.text)?.[1]);
  assert.ok(nextOffset > 0, "first part announces the next offset");
  const secondPart = await ok("feather_snapshot", { max_chars: 3000, offset: nextOffset });
  assert.match(secondPart.text, new RegExp(`Showing lines ${nextOffset + 1}-`));
  assert.ok(!secondPart.text.includes("Paragraph 1:"), "second part does not repeat the first");
  const found = await ok("feather_snapshot", { contains: "needle-in-haystack" });
  assert.match(found.text, /Showing matching lines 1-1 of 1\. Each starts with its line number[^\n]*\n\n(\d+): Paragraph 377:/);
  // That line number works as an offset into the full outline.
  const foundAt = Number(/\n\n(\d+): Paragraph 377:/.exec(found.text)?.[1]);
  assert.match((await ok("feather_snapshot", { offset: foundAt, max_chars: 500 })).text, /\n\nParagraph 377:/);
  assert.match((await ok("feather_snapshot", { contains: "zzz-not-there" })).text, /No line contains "zzz-not-there"/);
  assert.match((await ok("feather_snapshot", { offset: 99999 })).text, /is past the end/);
  passed("long pages page by line offset and can be searched");

  // ---- Tabs ----
  const second = await ok("feather_new_tab", { url: `${base}/page2` });
  const secondId = /in new tab (t\d+)/.exec(second.text)?.[1];
  assert.ok(secondId, "new_tab names the new tab");
  const listed = await ok("feather_list_tabs", { response_format: "json" });
  const tabs = listed.structured?.tabs as Array<{ id: string; active: boolean; url: string }>;
  assert.ok(tabs.length >= 2 && tabs.find(tab => tab.id === secondId)?.active, "the new tab is active");
  const firstId = tabs.find(tab => tab.url.endsWith("/long"))?.id;
  assert.ok(firstId, "the first tab still shows its page");
  // tab_id acts on a tab without switching to it.
  assert.equal((await ok("feather_evaluate", { code: "document.title", tab_id: firstId })).text, "Long page");
  assert.equal((await ok("feather_evaluate", { code: "document.title" })).text, "Second page");
  assert.match((await ok("feather_select_tab", { tab_id: firstId })).text, new RegExp(`Tab ${firstId} is now the active tab`));
  assert.equal((await ok("feather_evaluate", { code: "document.title" })).text, "Long page");
  const viaNavigate = await ok("feather_navigate", { url: `${base}/page2?from=third`, new_tab: true, include_snapshot: false });
  const thirdId = /in new tab (t\d+)/.exec(viaNavigate.text)?.[1];
  assert.ok(thirdId && thirdId !== secondId);
  assert.match((await ok("feather_close_tab")).text, new RegExp(`Closed tab ${thirdId}`));
  assert.match((await ok("feather_close_tab", { tab_id: secondId })).text, new RegExp(`Closed tab ${secondId}`));
  await fails("feather_select_tab", { tab_id: secondId }, /There is no tab/);
  await fails("feather_navigate", { url: base, tab_id: "t999" }, /There is no tab t999/);
  assert.match((await ok("feather_new_tab")).text, /Opened blank tab t\d+/);
  await ok("feather_close_tab");
  passed("tabs: open, list, act on one without switching, switch, close");

  // ---- Cookies ----
  await ok("feather_navigate", { url: `${base}/cookie` });
  const cookies = await ok("feather_get_cookies", { domain: "127.0.0.1" });
  assert.match(cookies.text, /smoke_session \u2014 127\.0\.0\.1\/ \(http-only\)/);
  assert.ok(!cookies.text.includes("abc123"), "cookie values are hidden by default");
  const withValues = await ok("feather_get_cookies", { include_values: true, response_format: "json" });
  assert.equal((withValues.structured?.cookies as Array<{ name: string; value: string }>).find(cookie => cookie.name === "smoke_session")?.value, "abc123");
  await ok("feather_clear_cookies");
  assert.match((await ok("feather_get_cookies")).text, /holds no cookies/);
  passed("cookies: list without values, with values on request, clear");

  // ---- Cookie CRUD (set_cookie + delete_cookies) ----
  const setTok = await ok("feather_set_cookie", {
    name: "agent_tok",
    value: "tok-xyz-123",
    url: base,
    http_only: true,
    same_site: "Lax"
  });
  assert.match(setTok.text, /Set cookie "agent_tok"/);
  await ok("feather_set_cookie", { name: "keep_me", value: "stay-v1", url: base });
  const afterSet = await ok("feather_get_cookies", { include_values: true, response_format: "json" });
  const setList = afterSet.structured?.cookies as Array<{ name: string; value: string; http_only: boolean }>;
  assert.equal(setList.find(c => c.name === "agent_tok")?.value, "tok-xyz-123");
  assert.equal(setList.find(c => c.name === "agent_tok")?.http_only, true);
  assert.equal(setList.find(c => c.name === "keep_me")?.value, "stay-v1");
  const delTok = await ok("feather_delete_cookies", { name: "agent_tok", url: base });
  assert.match(delTok.text, /Deleted cookie "agent_tok"/);
  const afterDel = await ok("feather_get_cookies", { include_values: true, response_format: "json" });
  const delList = afterDel.structured?.cookies as Array<{ name: string; value: string }>;
  assert.equal(delList.find(c => c.name === "agent_tok"), undefined, "deleted cookie must be gone");
  assert.equal(delList.find(c => c.name === "keep_me")?.value, "stay-v1", "unrelated cookie must remain");
  await ok("feather_clear_cookies");
  passed("set_cookie and delete_cookies manage individual cookies without disturbing others");

  // ---- Hover, drag-and-drop, file upload, batch fill_form ----
  await ok("feather_navigate", { url: `${base}/interact` });
  const hovered = await ok("feather_hover", { label: "Hover me" });
  assert.match(hovered.text, /Hovered over button "Hover me"/);
  assert.match((await ok("feather_snapshot", { contains: "hovered!" })).text, /hovered!/);
  passed("hover triggers pointer/mouse enter handlers");

  const dragged = await ok("feather_drag", { source_selector: "#drag-src", target_selector: "#drop-zone" });
  assert.match(dragged.text, /Dragged /);
  assert.match((await ok("feather_snapshot", { contains: "dropped:" })).text, /dropped: feather-payload/);
  passed("drag dispatches pointer and HTML5 DataTransfer drop events");

  const uploadFilePath = path.join(dataRoot, "hello-feather.txt");
  writeFileSync(uploadFilePath, "hello from feather upload", "utf8");
  const uploaded = await ok("feather_upload_file", { selector: "#upload", paths: [uploadFilePath] });
  assert.match(uploaded.text, /Attached 1 file \(hello-feather\.txt/);
  assert.match((await ok("feather_wait_for", { text: "hello from feather upload", timeout_ms: 3000 })).text, /Found after/);
  assert.match((await ok("feather_snapshot", { contains: "hello-feather.txt" })).text, /hello-feather\.txt\|25\|text\/plain\|hello from feather upload/);
  await fails("feather_upload_file", { selector: "#upload", paths: ["relative.txt"] }, /must be absolute/);
  await fails("feather_upload_file", { selector: "#hover-btn", paths: [uploadFilePath] }, /not an <input type="file">/);
  await fails("feather_upload_file", { selector: "#upload", paths: [uploadFilePath, uploadFilePath] }, /accepts only one file/);
  passed("upload_file attaches real File objects with content and validates errors");

  const filled = await ok("feather_fill_form", {
    fields: [
      { label: "Batch query", value: "agent-batch" },
      { label: "Batch agree", value: true },
      { selector: "#bsize", value: "Large" }
    ],
    submit: true
  });
  assert.match(filled.text, /Filled 3 fields and pressed Enter/);
  assert.match(filled.text, /Page: Results/);
  assert.match(filled.text, /q=agent-batch;agree=on;size=l/);
  passed("fill_form fills textbox, checkbox, and select in one call and submits");

  // ---- Viewport resize (including persistence across full_page screenshot) ----
  await ok("feather_navigate", { url: base, include_snapshot: false });
  const resized = await ok("feather_resize", { width: 480, height: 640 });
  assert.match(resized.text, /Resized viewport to 480x640 px/);
  assert.equal((await ok("feather_evaluate", { code: "window.innerWidth + 'x' + window.innerHeight" })).text, "480x640");
  assert.match((await ok("feather_screenshot")).text, /480x640 px PNG/);
  assert.match((await ok("feather_screenshot", { full_page: true })).text, /480x(\d{4}) px PNG/);
  // Custom viewport must still be 480x640 after a full-page screenshot.
  assert.match((await ok("feather_screenshot")).text, /480x640 px PNG/);
  const resetView = await ok("feather_resize", { reset: true });
  assert.match(resetView.text, new RegExp(`Reset viewport to ${defaultDims} px`));
  assert.match((await ok("feather_screenshot")).text, new RegExp(`${defaultDims} px PNG`));
  await fails("feather_resize", { reset: true, width: 500, height: 500 }, /either reset=true or width\/height/);
  passed("resize updates viewport & screenshots, survives full_page capture, and resets cleanly");

  // ---- Console logs, network inspection, JavaScript dialogs, custom headers ----
  const diagTab = await ok("feather_new_tab", { url: `${base}/dialogs`, include_snapshot: false });
  assert.match(diagTab.text, /in new tab t\d+/);
  // Let the async startup fetches complete.
  await ok("feather_wait_for", { timeout_ms: 400 });

  const consoleAll = await ok("feather_console_messages", { response_format: "json" });
  const cMsgs = (consoleAll.structured?.messages ?? []) as Array<{ id: number; level: string; text: string }>;
  const logMsg = cMsgs.find(m => m.level === "log" && m.text.includes("startup-log 42"));
  assert.ok(logMsg, `expected startup-log in ${JSON.stringify(cMsgs)}`);
  assert.ok(cMsgs.some(m => m.level === "warning" && m.text.includes("startup-warn")), `expected startup-warn in ${JSON.stringify(cMsgs)}`);
  assert.ok(cMsgs.some(m => m.level === "error" && m.text.includes("startup-err")), `expected startup-err in ${JSON.stringify(cMsgs)}`);
  const singleByTool = await ok("feather_get_console_message", { id: logMsg.id });
  assert.match(singleByTool.text, /Console message #\d+ \[log\]/);
  assert.match(singleByTool.text, /startup-log 42/);
  const singleByParam = await ok("feather_console_messages", { id: logMsg.id });
  assert.match(singleByParam.text, /startup-log 42/);
  await fails("feather_get_console_message", { id: 999999 }, /No console message with id 999999/);
  const consoleWarnAlias = await ok("feather_console_messages", { level: "warn" });
  assert.match(consoleWarnAlias.text, /\[warning\] startup-warn/);
  const consoleErrOnly = await ok("feather_console_messages", { level: "error" });
  assert.match(consoleErrOnly.text, /\[error\] startup-err/);
  assert.ok(!consoleErrOnly.text.includes("startup-warn"), "level=error excludes warnings");
  await ok("feather_console_messages", { clear: true });
  assert.match((await ok("feather_console_messages")).text, /No console messages recorded/);
  passed("console_messages and get_console_message capture startup logs, inspect by id, filter, and clear");

  const netAll = await ok("feather_network_requests", { response_format: "json" });
  const reqs = (netAll.structured?.requests ?? []) as Array<{ id: number; url: string; status: number }>;
  const apiReq = reqs.find(r => r.url.endsWith("/api"));
  const missingReq = reqs.find(r => r.url.endsWith("/missing-sub"));
  assert.ok(apiReq && apiReq.status === 200, `expected 200 /api in ${JSON.stringify(reqs)}`);
  assert.ok(missingReq && missingReq.status === 404, `expected 404 /missing-sub in ${JSON.stringify(reqs)}`);
  const failedNet = await ok("feather_network_requests", { failed_only: true });
  assert.match(failedNet.text, /404.*\/missing-sub/);
  assert.ok(!failedNet.text.includes("/api "), "failed_only excludes 200 /api");
  const apiDetail = await ok("feather_get_network_request", { request_id: apiReq.id });
  assert.match(apiDetail.text, /Request #\d+: GET .*\/api/);
  assert.match(apiDetail.text, /fetched from api/);
  await fails("feather_get_network_request", { request_id: 999999 }, /No network request with id 999999/);
  passed("network_requests and get_network_request capture status, filters, headers and body preview");

  // Dialogs: default policy dismisses confirm (false) and prompt (null).
  await ok("feather_click", { label: "Trigger confirm" });
  await ok("feather_click", { label: "Trigger prompt" });
  assert.match((await ok("feather_snapshot", { contains: "confirm=" })).text, /confirm=false/);
  assert.match((await ok("feather_snapshot", { contains: "prompt=" })).text, /prompt=null/);
  // Switch policy to accept with custom prompt text.
  const armed = await ok("feather_handle_dialog", { accept: true, prompt_text: "Agent" });
  assert.match(armed.text, /will be accepted \(prompt text: "Agent"\)/);
  assert.match(armed.text, /confirm\("proceed\?"\) -> dismissed/);
  await ok("feather_click", { label: "Trigger alert" });
  await ok("feather_click", { label: "Trigger confirm" });
  await ok("feather_click", { label: "Trigger prompt" });
  assert.match((await ok("feather_snapshot", { contains: "confirm=" })).text, /confirm=true/);
  assert.match((await ok("feather_snapshot", { contains: "prompt=" })).text, /prompt=Agent/);
  const dialogLog = await ok("feather_handle_dialog", { clear: true, response_format: "json" });
  const dialogs = (dialogLog.structured?.dialogs ?? []) as Array<{ kind: string; accepted: boolean; response?: string }>;
  assert.ok(dialogs.some(d => d.kind === "alert"), "alert recorded");
  assert.ok(dialogs.some(d => d.kind === "prompt" && d.accepted && d.response === "Agent"), "prompt response recorded");
  assert.match((await ok("feather_handle_dialog")).text, /No JavaScript dialogs/);
  await fails("feather_handle_dialog", { accept: false, prompt_text: "nope" }, /only be used with accept=true/);
  passed("handle_dialog configures accept/dismiss/prompt_text and reads/clears dialog history");

  // Extra HTTP headers per tab.
  const setHdrs = await ok("feather_set_headers", { headers: { "X-Feather-Test": "v1.5-ok", Authorization: "Bearer tok-123" } });
  assert.match(setHdrs.text, /Set 2 extra HTTP headers/);
  const echoed = JSON.parse((await ok("feather_evaluate", { code: "fetch('/echo-headers').then(function (r) { return r.text(); })" })).text) as {
    xFeatherTest: string | null;
    authorization: string | null;
  };
  assert.equal(echoed.xFeatherTest, "v1.5-ok");
  assert.equal(echoed.authorization, "Bearer tok-123");
  await ok("feather_set_headers", { headers: {} });
  const echoedAfterClear = JSON.parse((await ok("feather_evaluate", { code: "fetch('/echo-headers').then(function (r) { return r.text(); })" })).text) as {
    xFeatherTest: string | null;
    authorization: string | null;
  };
  assert.equal(echoedAfterClear.xFeatherTest, null);
  assert.equal(echoedAfterClear.authorization, null);
  await ok("feather_close_tab");
  passed("set_headers attaches custom headers to outgoing requests and clears with {}");

  // ---- Same-origin iframe traversal & interaction ----
  const iframePage = await ok("feather_navigate", { url: `${base}/iframe-host` });
  assert.match(iframePage.text, /--- iframe/);
  assert.match(iframePage.text, /Inside frame/);
  assert.match(iframePage.text, /\[button: Frame Button\]\(e\d+\)/);
  await ok("feather_click", { label: "Frame Button" });
  assert.match((await ok("feather_snapshot", { contains: "frame button clicked" })).text, /frame button clicked/);
  passed("same-origin iframes appear in snapshots and their controls can be clicked");

  // ---- PDF export ----
  await ok("feather_navigate", { url: base, include_snapshot: false });
  const pdfPath = path.join(dataRoot, "export.pdf");
  const pdfOut = await ok("feather_pdf", {
    save_to: pdfPath,
    landscape: true,
    print_background: true,
    scale: 0.9,
    page_ranges: "1"
  });
  assert.match(pdfOut.text, /Saved PDF of .* to .*export\.pdf/);
  const pdfBuf = readFileSync(pdfPath);
  assert.match(pdfBuf.subarray(0, 8).toString("latin1"), /^%PDF-1\.\d/, "saved file must have %PDF-1.x header");
  assert.ok(pdfBuf.toString("latin1").includes("%%EOF"), "saved PDF must contain %%EOF trailer");
  await fails("feather_pdf", { save_to: pdfPath }, /already exists and will not be overwritten/);
  await fails("feather_pdf", { save_to: "relative.pdf" }, /must be an absolute path/);
  await fails("feather_pdf", { save_to: path.join(dataRoot, "bad.txt") }, /must end in \.pdf/);
  passed("pdf exports valid %PDF-1.4 files with options and refuses overwrites");

  // ---- Network mocking (Fetch interception) ----
  const mockTab = await ok("feather_new_tab", { url: base, include_snapshot: false });
  assert.match(mockTab.text, /in new tab t\d+/);
  const mocked = await ok("feather_mock_network", {
    rules: [
      {
        url_pattern: "*/mock-json*",
        action: "fulfill",
        status: 201,
        headers: { "Content-Type": "application/json", "X-Mocked": "feather-v1.5" },
        body: JSON.stringify({ mocked: true, count: 7 })
      },
      {
        url_pattern: "*/mock-abort*",
        action: "abort"
      }
    ]
  });
  assert.match(mocked.text, /Enabled 2 network mock rules/);
  const mockJsonRes = JSON.parse(
    (
      await ok("feather_evaluate", {
        code: "fetch('/mock-json').then(function (r) { return r.json().then(function (j) { return { status: r.status, hdr: r.headers.get('x-mocked'), data: j }; }); })"
      })
    ).text
  ) as { status: number; hdr: string | null; data: { mocked: boolean; count: number } };
  assert.equal(mockJsonRes.status, 201);
  assert.equal(mockJsonRes.hdr, "feather-v1.5");
  assert.deepEqual(mockJsonRes.data, { mocked: true, count: 7 });
  const mockAbortRes = (
    await ok("feather_evaluate", {
      code: "fetch('/mock-abort').then(function () { return 'unexpected-ok'; }, function () { return 'aborted-ok'; })"
    })
  ).text;
  assert.equal(mockAbortRes, "aborted-ok");
  await fails("feather_mock_network", { clear: true, rules: [{ url_pattern: "*", action: "abort" }] }, /either clear=true or rules/);
  const clearedMock = await ok("feather_mock_network", { clear: true });
  assert.match(clearedMock.text, /Cleared all network mock rules/);
  assert.equal((await ok("feather_evaluate", { code: "fetch('/api').then(function (r) { return r.text(); })" })).text, "fetched from api");
  await ok("feather_close_tab");
  passed("mock_network fulfills synthetic JSON responses, aborts matching requests, and clears cleanly");

  // ---- Environment emulation (media, UA, timezone, locale, geolocation, JS/cache) ----
  await ok("feather_new_tab", { url: base, include_snapshot: false });
  const emu = await ok("feather_emulate", {
    color_scheme: "dark",
    reduced_motion: "reduce",
    user_agent: "FeatherAgent/1.5",
    platform: "Linux x86_64",
    timezone: "America/New_York",
    locale: "fr-FR",
    latitude: 37.7749,
    longitude: -122.4194,
    accuracy: 15,
    cache_disabled: true
  });
  assert.match(emu.text, /color_scheme=dark/);
  assert.match(emu.text, /timezone=America\/New_York/);
  const emuCheck = JSON.parse(
    (
      await ok("feather_evaluate", {
        code: "(function () { return new Promise(function (resolve) { navigator.geolocation.getCurrentPosition(function (pos) { resolve({ dark: window.matchMedia('(prefers-color-scheme: dark)').matches, reduced: window.matchMedia('(prefers-reduced-motion: reduce)').matches, ua: navigator.userAgent, platform: navigator.platform, tz: Intl.DateTimeFormat().resolvedOptions().timeZone, lat: pos.coords.latitude, lon: pos.coords.longitude }); }, function (err) { resolve({ err: err.message }); }); }); })()"
      })
    ).text
  ) as { dark: boolean; reduced: boolean; ua: string; platform: string; tz: string; lat: number; lon: number };
  assert.equal(emuCheck.dark, true);
  assert.equal(emuCheck.reduced, true);
  assert.equal(emuCheck.ua, "FeatherAgent/1.5");
  assert.equal(emuCheck.platform, "Linux x86_64");
  assert.equal(emuCheck.tz, "America/New_York");
  assert.ok(Math.abs(emuCheck.lat - 37.7749) < 0.0001 && Math.abs(emuCheck.lon - -122.4194) < 0.0001);
  await ok("feather_emulate", { clear_geolocation: true, javascript_disabled: true });
  await ok("feather_emulate", { javascript_disabled: false, color_scheme: "light", timezone: "", cache_disabled: false });
  assert.equal((await ok("feather_evaluate", { code: "window.matchMedia('(prefers-color-scheme: dark)').matches" })).text, "false");
  await ok("feather_emulate", { color_scheme: "" });
  // Network & CPU throttling in feather_emulate
  const throttled = await ok("feather_emulate", { network_conditions: "offline", cpu_throttling_rate: 4 });
  assert.match(throttled.text, /network_conditions=offline/);
  assert.match(throttled.text, /cpu_throttling_rate=4x/);
  const offlineFetch = (
    await ok("feather_evaluate", {
      code: "fetch('/api').then(function(){ return 'unexpected-online'; }, function(){ return 'offline-failed'; })"
    })
  ).text;
  assert.equal(offlineFetch, "offline-failed");
  await ok("feather_emulate", { network_conditions: "slow-3g", cpu_throttling_rate: 1 });
  await ok("feather_emulate", { network_conditions: "online" });
  assert.equal((await ok("feather_evaluate", { code: "fetch('/api').then(function(r){ return r.text(); })" })).text, "fetched from api");
  await fails("feather_emulate", { latitude: 10 }, /both latitude and longitude/);
  await fails("feather_emulate", {}, /at least one emulation setting/);
  await ok("feather_close_tab");
  passed("emulate configures dark mode, UA/platform, timezone, locale, geolocation, JS/cache, network offline/3G, and CPU throttling");

  // ---- Coordinate mouse (feather_mouse) ----
  await ok("feather_new_tab", { url: base, include_snapshot: false });
  const counterRect = JSON.parse(
    (await ok("feather_evaluate", { code: "var r=document.getElementById('counter').getBoundingClientRect(); ({x:Math.round(r.left+r.width/2),y:Math.round(r.top+r.height/2)})" })).text
  ) as { x: number; y: number };
  await ok("feather_mouse", { action: "move", x: counterRect.x, y: counterRect.y });
  await ok("feather_mouse", { action: "click", x: counterRect.x, y: counterRect.y });
  assert.match((await ok("feather_snapshot", { contains: "Count 1" })).text, /Count 1/);
  await ok("feather_mouse", { action: "down", x: counterRect.x, y: counterRect.y });
  await ok("feather_mouse", { action: "up", x: counterRect.x, y: counterRect.y });
  assert.match((await ok("feather_snapshot", { contains: "Count 2" })).text, /Count 2/);
  await ok("feather_mouse", { action: "drag", x: 10, y: 10, end_x: 60, end_y: 60 });
  await ok("feather_mouse", { action: "wheel", delta_y: 300 });
  passed("feather_mouse handles move, click, down, up, drag, and wheel by coordinates");

  // ---- Storage (localStorage, sessionStorage, Playwright storageState) ----
  await ok("feather_storage", { storage: "local", action: "set", key: "theme", value: "dark" });
  assert.equal((await ok("feather_storage", { storage: "local", action: "get", key: "theme" })).text, "dark");
  assert.match((await ok("feather_storage", { storage: "local", action: "list" })).text, /theme = dark/);
  await ok("feather_storage", { storage: "session", action: "set", key: "step", value: "3" });
  assert.equal((await ok("feather_storage", { storage: "session", action: "get", key: "step" })).text, "3");
  await ok("feather_storage", { storage: "session", action: "delete", key: "step" });
  assert.match((await ok("feather_storage", { storage: "session", action: "get", key: "step" })).text, /has no key/);
  await ok("feather_storage", { storage: "session", action: "clear" });

  await ok("feather_set_cookie", { name: "state_cookie", value: "saved-v15", url: base });
  const statePath = path.join(dataRoot, "storage-state.json");
  const exported = await ok("feather_storage", { storage: "state", action: "export", path: statePath });
  assert.match(exported.text, /Exported storage state/);
  assert.ok(existsSync(statePath), "storage state file must be written");
  await ok("feather_clear_cookies");
  await ok("feather_storage", { storage: "local", action: "clear" });
  assert.match((await ok("feather_storage", { storage: "local", action: "list" })).text, /empty/);
  const imported = await ok("feather_storage", { storage: "state", action: "import", path: statePath });
  assert.match(imported.text, /Imported storage state/);
  assert.equal((await ok("feather_storage", { storage: "local", action: "get", key: "theme" })).text, "dark");
  const restoredCookies = await ok("feather_get_cookies", { include_values: true, response_format: "json" });
  assert.equal(
    (restoredCookies.structured?.cookies as Array<{ name: string; value: string }>).find(c => c.name === "state_cookie")?.value,
    "saved-v15"
  );
  passed("feather_storage manages localStorage, sessionStorage, and Playwright storageState export/import");

  // ---- Computed CSS styles (feather_get_styles) ----
  const styles = await ok("feather_get_styles", {
    selector: "#go",
    properties: ["display", "cursor", "font-size"],
    response_format: "json"
  });
  const styleMap = styles.structured?.styles as Record<string, string>;
  assert.ok(styleMap && typeof styleMap["display"] === "string" && styleMap["display"].length > 0, "display style returned");
  assert.ok(typeof styleMap["font-size"] === "string" && styleMap["font-size"].endsWith("px"), "font-size returned");
  const defaultStyles = await ok("feather_get_styles", { selector: "h1" });
  assert.match(defaultStyles.text, /Box: x=.*width=.*height=/);
  passed("feather_get_styles returns filtered & default computed CSS styles plus bounding box");

  // ---- Deterministic assertions & locator generation (feather_verify) ----
  const vEl = await ok("feather_verify", { check: "element_visible", selector: "#go" });
  assert.match(vEl.text, /^PASS:/);
  const vRole = await ok("feather_verify", { check: "element_visible", role: "button", accessible_name: "Go" });
  assert.match(vRole.text, /^PASS:/);
  const vTxtOk = await ok("feather_verify", { check: "text_visible", text: "Test shop" });
  assert.match(vTxtOk.text, /^PASS:/);
  const vTxtHidden = await ok("feather_verify", { check: "text_visible", text: "SECRET HIDDEN TEXT" });
  assert.match(vTxtHidden.text, /^FAIL:/);
  const vList = await ok("feather_verify", { check: "list_visible", selector: "nav", items: ["Second page", "Cookie page"] });
  assert.match(vList.text, /^PASS:/);
  await ok("feather_type", { selector: "#q", text: "verify-me" });
  const vVal = await ok("feather_verify", { check: "value", selector: "#q", expected_value: "verify-me" });
  assert.match(vVal.text, /^PASS:/);
  const vLoc = await ok("feather_verify", { check: "generate_locator", selector: "#go" });
  assert.match(vLoc.text, /CSS selector: #go/);
  assert.match(vLoc.text, /Playwright locator: getByRole\("button"/);
  passed("feather_verify checks element/text/list visibility, values, and generates stable locators");

  // ---- Performance tracing, Web Vitals insights & V8 heap snapshot ----
  const tracePath = path.join(dataRoot, "feather-trace.json");
  const trStart = await ok("feather_trace_start", { reload: true });
  assert.match(trStart.text, /Started performance trace.*reloaded/);
  const trStop = await ok("feather_trace_stop", { path: tracePath, response_format: "json" });
  assert.ok(Number(trStop.structured?.eventCount) > 0, `expected trace events, got ${JSON.stringify(trStop.structured)}`);
  const traceJson = JSON.parse(readFileSync(tracePath, "utf8")) as { traceEvents: unknown[] };
  assert.ok(Array.isArray(traceJson.traceEvents) && traceJson.traceEvents.length > 0, "saved trace JSON contains traceEvents");

  const insights = await ok("feather_performance_insights", { response_format: "json" });
  const domStats = insights.structured?.dom as { nodeCount: number } | undefined;
  assert.ok(domStats && domStats.nodeCount > 10, "performance_insights reports DOM node count");
  assert.ok(insights.structured?.lastTrace, "performance_insights includes last trace summary");
  const insightsMd = await ok("feather_performance_insights");
  assert.match(insightsMd.text, /Navigation:/);
  assert.match(insightsMd.text, /JS Heap:/);
  assert.match(insightsMd.text, /Insights:/);

  const heapPath = path.join(dataRoot, "feather.heapsnapshot");
  const heap = await ok("feather_heap_snapshot", { path: heapPath, response_format: "json" });
  assert.ok(existsSync(heapPath) && statSync(heapPath).size > 10_000, "heap snapshot file written");
  assert.ok(Number(heap.structured?.nodeCount) > 100, "heap snapshot reports V8 nodeCount");
  const heapRaw = readFileSync(heapPath, "utf8");
  assert.ok(heapRaw.includes('"snapshot"') && heapRaw.includes('"nodes"'), "valid V8 heapsnapshot JSON");
  await ok("feather_close_tab");
  passed("trace_start/trace_stop, performance_insights, and heap_snapshot work end-to-end");

  // ---- Direct HTML injection (set_content) ----
  const injected = await ok("feather_set_content", {
    html: "<!doctype html><html><head><title>Injected Content</title></head><body><h1>Direct HTML</h1><button id=\"hi\" onclick=\"document.getElementById('msg').textContent='clicked-direct'\">Say Hi</button><p id=\"msg\">idle</p></body></html>"
  });
  assert.match(injected.text, /Page: Injected Content/);
  assert.match(injected.text, /# Direct HTML/);
  assert.match(injected.text, /\[button: Say Hi\]\(e\d+\)/);
  await ok("feather_click", { label: "Say Hi" });
  assert.match((await ok("feather_snapshot", { contains: "clicked-direct" })).text, /clicked-direct/);
  passed("set_content loads raw HTML directly and supports immediate snapshot and interaction");

  // ---- Bad addresses ----
  await fails("feather_navigate", { url: "file:///C:/Windows/win.ini" }, /can open http and https addresses/);
  await fails("feather_navigate", { url: "javascript:alert(1)" }, /can open http and https addresses/);
  await fails("feather_navigate", { url: "http://" }, /is not a web address/);
  await fails("feather_navigate", { url: "https://no-such-host.invalid/" }, /Could not load https:\/\/no-such-host\.invalid\/.*previous page/s);
  await fails("feather_navigate", { url: `${base}/slow`, timeout_ms: 600 }, /did not finish loading within/);
  await fails("feather_navigate", { url: base, bogus: true } as Record<string, unknown>, /bogus|Unrecognized/i);
  // The slow load above is still occupying its tab; a fresh tab must work straight away.
  const recovered = await ok("feather_new_tab", { url: `${base}/page2` });
  assert.match(recovered.text, /Page: Second page/);
  const missing = await ok("feather_navigate", { url: `${base}/nope` });
  assert.match(missing.text, /Page: Not found/);
  passed("bad addresses, unreachable hosts and slow pages fail with usable messages");

  // ---- Shutting down ----
  assert.match((await ok("feather_stop")).text, /has been shut down/);
  assert.ok(!featherPids().includes(featherPid), "feather.exe is gone after feather_stop");
  assert.equal(readdirSync(path.join(dataRoot, "sessions")).length, 0, "the temporary profile was deleted");
  assert.equal(readdirSync(path.join(dataRoot, "running")).length, 0, "the run record was deleted");
  passed("stop ends the process and removes the temporary profile");

  // Feather comes back on demand, and goes away with the client.
  const again = await ok("feather_navigate", { url: `${base}/page2`, include_snapshot: false });
  assert.match(again.text, /Page: Second page/);
  const restartedPid = (await ok("feather_status", { response_format: "json" })).structured?.pid as number;
  assert.ok(restartedPid !== featherPid && featherPids().includes(restartedPid));
  passed("Feather restarts on demand after feather_stop");

  // Feather dying under the server: the next call starts a new one and says what was lost, once.
  forceKill(restartedPid);
  await new Promise(resolve => setTimeout(resolve, 800));
  const afterCrash = await ok("feather_navigate", { url: `${base}/page2`, include_snapshot: false });
  assert.match(afterCrash.text, /Feather exited unexpectedly .* started again, so the tabs that were open before are gone/);
  assert.match(afterCrash.text, /Page: Second page/);
  assert.ok(!/exited unexpectedly/.test((await ok("feather_snapshot")).text), "the restart is reported once");
  const lastPid = (await ok("feather_status", { response_format: "json" })).structured?.pid as number;
  assert.ok(lastPid !== restartedPid && featherPids().includes(lastPid));
  passed("a Feather that dies mid-session is replaced on the next call, which says so");

  await client.close();
  let gone = false;
  for (let attempt = 0; attempt < 50 && !gone; attempt++) {
    await new Promise(resolve => setTimeout(resolve, 200));
    gone = !featherPids().includes(lastPid);
  }
  assert.ok(gone, "feather.exe exits when the client disconnects");
  assert.ok(bystanders.every(pid => featherPids().includes(pid)), "Feather processes that were already running must be left alone");
  passed("Feather exits when the client disconnects; other Feather processes are untouched");

  console.error(`\nSmoke test passed (${step} checks).`);
} catch (error) {
  console.error(`\nSmoke test FAILED after ${step} passing checks:\n${error instanceof Error ? (error.stack ?? error.message) : String(error)}`);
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
