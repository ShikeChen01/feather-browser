#!/usr/bin/env node
/**
 * feather-mcp-server: lets an AI agent browse the web with the Feather
 * browser's own engine (headless, sandboxed, a few megabytes per tab).
 *
 * Speaks MCP over stdio. Feather is started on the first browsing call and
 * shut down when the client disconnects.
 */
import { McpServer } from "@modelcontextprotocol/server";
import { serveStdio } from "@modelcontextprotocol/server/stdio";

import { loadConfig, SERVER_NAME, SERVER_VERSION } from "./config.js";
import { Engine } from "./engine.js";
import { registerTools } from "./tools.js";

const INSTRUCTIONS = `Browse the web with Feather, a lightweight browser with its own rendering and JavaScript engine. Pages are read as text outlines, not screenshots.

Typical flow: feather_navigate opens a page and returns its outline, in which every link, button and field is marked [label](eN). Act on one with feather_click, feather_type or feather_select_option using that ref (or its visible label), then read the result. feather_snapshot re-reads the page, continues a long one, or searches it with contains.

Things to know about Feather's engine:
- It is young. Plain and server-rendered pages work well; script-heavy web apps may render partly or not at all. If a page comes back empty or broken, say so rather than retrying.
- If content is still loading asynchronously, call feather_wait_for with the text you expect.
- Each run starts with a fresh, private profile (no cookies or logins), separate from any Feather window the user has open.`;

const config = loadConfig();
const engine = new Engine(config);

function createServer(): McpServer {
  const server = new McpServer({ name: SERVER_NAME, version: SERVER_VERSION }, { instructions: INSTRUCTIONS });
  registerTools(server, engine);
  return server;
}

const handle = serveStdio(createServer, {
  onerror: error => console.error(`${SERVER_NAME}: ${error.message}`)
});

let shuttingDown = false;
async function shutdown(exitCode: number): Promise<void> {
  if (shuttingDown) return;
  shuttingDown = true;
  // Stop Feather first: it is the part that would otherwise outlive this process.
  await engine.stop().catch(() => undefined);
  await handle.close().catch(() => undefined);
  process.exit(exitCode);
}

// The client closing our stdin is how an MCP session ends.
process.stdin.on("end", () => void shutdown(0));
process.stdin.on("close", () => void shutdown(0));
for (const signal of ["SIGINT", "SIGTERM", "SIGHUP", "SIGBREAK"] as const) {
  process.on(signal, () => void shutdown(0));
}
process.on("uncaughtException", error => {
  console.error(`${SERVER_NAME}: unexpected error: ${error.stack ?? error.message}`);
  void shutdown(1);
});
process.on("unhandledRejection", reason => {
  console.error(`${SERVER_NAME}: unhandled rejection: ${reason instanceof Error ? (reason.stack ?? reason.message) : String(reason)}`);
});
// If anything exits the process without going through shutdown(), still take Feather down.
process.on("exit", () => engine.killNow());

console.error(`${SERVER_NAME} ${SERVER_VERSION} running on stdio`);
