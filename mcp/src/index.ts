#!/usr/bin/env node
/**
 * feather-mcp-server: lets an AI agent browse the web with Feather Browser
 * v1.5.0 (lightweight, low-RAM, Chromium/CDP-compatible).
 *
 * Speaks MCP over stdio. Feather is started on the first browsing call and
 * shut down when the client disconnects.
 */
import { McpServer } from "@modelcontextprotocol/server";
import { serveStdio } from "@modelcontextprotocol/server/stdio";

import { DEVTOOLS_COMPAT_INSTRUCTIONS, registerDevtoolsCompatTools } from "./compat-devtools.js";
import { PLAYWRIGHT_COMPAT_INSTRUCTIONS, registerPlaywrightCompatTools } from "./compat-playwright.js";
import { loadConfig, SERVER_NAME, SERVER_VERSION } from "./config.js";
import { Engine } from "./engine.js";
import { registerTools } from "./tools.js";

const INSTRUCTIONS = `Browse and inspect the web with Feather Browser (v1.5.0), a lightweight, low-RAM, Chromium/CDP-compatible browser built for AI agents. Pages are read as structured text outlines, not screenshots.

Typical flow: feather_navigate opens a page and returns its outline, in which every link, button and field (including inside same-origin iframes) is marked [label](eN). Act on controls with feather_click, feather_hover, feather_drag, feather_type, feather_select_option, feather_fill_form or feather_upload_file using that ref (or visible label). Use feather_snapshot to re-read, page through, or search a page with contains.

Debugging, emulation & session tools:
- feather_console_messages reads console.log/warn/error output and uncaught JS errors captured via CDP.
- feather_network_requests and feather_get_network_request inspect HTTP/HTTPS requests, headers, timings and response body previews captured via CDP.
- feather_mock_network intercepts matching requests to fulfill with synthetic responses or abort them.
- feather_emulate configures media/color-scheme/reduced-motion, User-Agent/platform, timezone, locale, geolocation, JavaScript toggle, and cache bypass.
- feather_set_content loads raw HTML directly into a tab; feather_pdf exports the page to PDF.
- feather_set_cookie and feather_delete_cookies manage individual cookies; feather_handle_dialog configures alert()/confirm()/prompt() answers.
- feather_set_headers attaches custom HTTP headers per tab; feather_resize changes viewport size for responsive testing and screenshots.

Things to know:
- If content is still loading asynchronously, call feather_wait_for with the text or selector you expect.
- Each run starts with a fresh, private profile (no cookies or logins), separate from any Feather window the user has open.`;

const config = loadConfig();
const engine = new Engine(config);

function createServer(): McpServer {
  const parts: string[] = [];
  const includeFeather = config.compat === "feather" || config.compat === "both" || config.compat === "all";
  const includePlaywright = config.compat === "playwright" || config.compat === "both" || config.compat === "all";
  const includeDevtools = config.compat === "devtools" || config.compat === "all";
  if (includeFeather) parts.push(INSTRUCTIONS);
  if (includePlaywright) parts.push(PLAYWRIGHT_COMPAT_INSTRUCTIONS);
  if (includeDevtools) parts.push(DEVTOOLS_COMPAT_INSTRUCTIONS);
  const server = new McpServer({ name: SERVER_NAME, version: SERVER_VERSION }, { instructions: parts.join("\n\n") });
  if (includeFeather) registerTools(server, engine);
  if (includePlaywright) registerPlaywrightCompatTools(server, engine);
  if (includeDevtools) registerDevtoolsCompatTools(server, engine);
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

console.error(`${SERVER_NAME} ${SERVER_VERSION} running on stdio${config.compat === "feather" ? "" : ` (compat=${config.compat})`}`);
