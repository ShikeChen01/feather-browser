#!/usr/bin/env node
/**
 * Records a real MCP session: starts the Feather MCP server over stdio, makes the
 * calls below on live websites, and saves every call with its timing and reply.
 *
 * The browser is headless, as it is for any MCP client. The picture comes from a
 * second DevTools connection to the same browser (`Page.startScreencast`), so it
 * shows what the agent's pages looked like while the calls ran.
 *
 * A fixed script picks the calls, not a language model. References such as `e12`
 * are still read out of the server's own replies, as a model would do it.
 *
 *   FEATHER_BIN=/path/to/feather node tools/record-agent-demo.mjs [output folder]
 *   python tools/render-agent-demo.py [output folder]
 */
import { spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const out = path.resolve(process.argv[2] ?? path.join(root, "target", "agent-demo"));
/** The size every Feather MCP tab starts with. */
const VIEW = { width: 1280, height: 840 };
/** Pause after each call, so a person can follow. The video says so. */
const PAUSE_MS = 1300;
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));

rmSync(path.join(out, "frames"), { recursive: true, force: true });
mkdirSync(path.join(out, "frames"), { recursive: true });
const dataRoot = mkdtempSync(path.join(os.tmpdir(), "feather-agent-demo-"));

// ---- MCP client -------------------------------------------------------------

const server = spawn(process.execPath, [path.join(root, "mcp", "dist", "index.js")], {
  stdio: ["pipe", "pipe", "inherit"],
  env: { ...process.env, FEATHER_MCP_DATA_ROOT: dataRoot },
});
const waiting = new Map();
let buffered = "";
server.stdout.setEncoding("utf8").on("data", chunk => {
  buffered += chunk;
  for (let end; (end = buffered.indexOf("\n")) >= 0; buffered = buffered.slice(end + 1)) {
    const line = buffered.slice(0, end).trim();
    if (!line) continue;
    const message = JSON.parse(line);
    waiting.get(message.id)?.(message);
    waiting.delete(message.id);
  }
});
let nextId = 0;
function request(method, params) {
  const id = ++nextId;
  return new Promise((resolve, reject) => {
    waiting.set(id, message => (message.error ? reject(new Error(message.error.message)) : resolve(message.result)));
    server.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
  });
}

const started = Date.now();
const calls = [];
let tab = 0;
/** Makes one call. The recording stops unless the reply matches `expect`. */
async function call(tool, args, expect = /./) {
  const entry = { at: Date.now() - started, tab, tool, args };
  const result = await request("tools/call", { name: tool, arguments: args });
  entry.ms = Date.now() - started - entry.at;
  entry.reply = result.content.filter(part => part.type === "text").map(part => part.text).join("\n");
  entry.tab = tab;
  calls.push(entry);
  console.log(`${String(entry.at).padStart(6)} ms  ${tool} ${JSON.stringify(args)} -> ${entry.ms} ms`);
  if (result.isError || !expect.test(entry.reply)) throw new Error(`${tool} failed: ${entry.reply}`);
  await sleep(PAUSE_MS);
  return entry.reply;
}

// ---- Screencast -------------------------------------------------------------

const frames = [];
const tabs = [];
async function watchPages() {
  const runDir = path.join(dataRoot, "running");
  const record = JSON.parse(readFileSync(path.join(runDir, readdirSync(runDir).find(name => name.endsWith(".json"))), "utf8"));
  const socket = new WebSocket(record.wsUrl);
  await new Promise((resolve, reject) => {
    socket.onopen = resolve;
    socket.onerror = () => reject(new Error("could not watch the browser"));
  });
  let id = 0;
  const send = (method, params = {}, sessionId) => socket.send(JSON.stringify({ id: ++id, method, params, sessionId }));
  socket.onmessage = event => {
    const { method, params, sessionId } = JSON.parse(event.data);
    if (method === "Target.targetCreated" && params.targetInfo.type === "page") {
      tabs.push({ target: params.targetInfo.targetId });
      send("Target.attachToTarget", { targetId: params.targetInfo.targetId, flatten: true });
    } else if (method === "Target.attachedToTarget") {
      tabs.find(t => t.target === params.targetInfo.targetId).session = params.sessionId;
      send("Page.startScreencast", { format: "jpeg", quality: 85, maxWidth: VIEW.width, maxHeight: VIEW.height }, params.sessionId);
    } else if (method === "Page.screencastFrame") {
      const file = `${String(frames.length).padStart(5, "0")}.jpg`;
      writeFileSync(path.join(out, "frames", file), Buffer.from(params.data, "base64"));
      frames.push({ at: Date.now() - started, tab: tabs.findIndex(t => t.session === sessionId), file });
      send("Page.screencastFrameAck", { sessionId: params.sessionId }, sessionId);
    }
  };
  send("Target.setDiscoverTargets", { discover: true });
  await sleep(500);
  return socket;
}

/** The `eN` reference of the first control whose label matches. */
function refOf(reply, label) {
  for (const [, text, ref] of reply.matchAll(/\[([^\]]*)\]\((e\d+)\)/g)) if (label.test(text)) return ref;
  throw new Error(`no control matching ${label} in:\n${reply.slice(0, 800)}`);
}

// ---- The session ------------------------------------------------------------

let watcher;
try {
  const hello = await request("initialize", {
    protocolVersion: "2025-06-18",
    capabilities: {},
    clientInfo: { name: "feather-agent-demo", version: "1.0.0" },
  });
  server.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");

  await call("feather_navigate", { url: "about:blank" });
  watcher = await watchPages();

  await call("feather_navigate", { url: "https://news.ycombinator.com/", include_snapshot: false });
  const stories = await call("feather_snapshot", { contains: "comments" });
  await call("feather_click", { ref: refOf(stories, /\d+\s*comments/) });
  await call("feather_scroll", { direction: "down", pages: 1 });

  tab = 1;
  await call("feather_new_tab", { url: "https://en.wikipedia.org/wiki/Main_Page", include_snapshot: false });
  await call("feather_type", { label: "Search Wikipedia", text: "Rust (programming language)", submit: true, include_snapshot: false });
  await call("feather_wait_for", { text: "Stable release" }, /^(?!Timed out)/);
  await call("feather_verify", { check: "text_visible", text: "Memory safety" }, /pass|visible/i);
  await call("feather_evaluate", {
    code: "[...document.querySelectorAll('.infobox tr')].find(r => /Stable release/.test(r.innerText)).innerText",
  });

  tab = 2;
  await call("feather_new_tab", { url: "https://github.com/rust-lang/rust/releases", include_snapshot: false });
  await call("feather_snapshot", { contains: "Rust 1." });
  await call("feather_scroll", { direction: "down", pages: 1 });
  await call("feather_list_tabs", {});
  await call("feather_status", {});

  writeFileSync(
    path.join(out, "session.json"),
    JSON.stringify(
      {
        recorded_at: new Date().toISOString(),
        platform: `${os.type()} ${os.release()} ${os.arch()}`,
        server: hello.serverInfo,
        view: VIEW,
        pause_ms: PAUSE_MS,
        length_ms: Date.now() - started,
        calls,
        frames,
      },
      null,
      1,
    ) + "\n",
  );
  console.log(`${calls.length} calls, ${frames.length} frames -> ${out}`);
} finally {
  watcher?.close();
  server.stdin.end();
  await new Promise(resolve => {
    server.on("exit", resolve);
    setTimeout(resolve, 8000).unref();
  });
  rmSync(dataRoot, { recursive: true, force: true, maxRetries: 8, retryDelay: 300 });
}
