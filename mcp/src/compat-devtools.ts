/**
 * Optional chrome-devtools-mcp drop-in compatibility layer (`--compat devtools` /
 * `FEATHER_MCP_COMPAT=devtools` / `--compat all`).
 *
 * Exposes all 32 core `chrome-devtools-mcp` tools (Input, Navigation, Emulation
 * & Viewport, Debugging & Inspection, Performance & Memory) backed by Feather
 * Browser v1.5.0 (lightweight, low-RAM, Chromium/CDP-compatible).
 */
import { existsSync, statSync, writeFileSync } from "node:fs";
import path from "node:path";

import type { McpServer } from "@modelcontextprotocol/server";
import * as z from "zod/v4";

import { ACTION_OUTLINE_CHARS, CHARACTER_LIMIT, MAX_FULL_PAGE_HEIGHT, MAX_INLINE_IMAGE_BYTES } from "./config.js";
import type { Engine } from "./engine.js";
import {
  type NetworkConditionPreset,
  type PageMark,
  type Tab,
  type Target,
  ToolError
} from "./tab.js";
import {
  clip,
  formatConsoleDetail,
  formatConsoleLine,
  formatDialogLine,
  formatHeapSnapshot,
  formatNetworkDetail,
  formatNetworkLine,
  formatPerformanceInsights,
  formatStylesResult,
  formatTraceSummary,
  formatValue,
  megabytes,
  normalizeUrl,
  outlineExcerpt,
  pageHeader,
  plural,
  STYLE_LIMITED_NOTE,
  takeLines,
  text,
  type ToolResult,
  wrapLong
} from "./tools.js";

export const DEVTOOLS_COMPAT_INSTRUCTIONS = `Browse, inspect, debug, and profile web pages using Feather Browser in Chrome DevTools MCP compatibility mode (32 chrome-devtools-mcp tools).

Pages are returned as compact structured text outlines where every interactive element is marked inline as [label](eN). Pass that eN ref as uid to click, hover, drag, fill, fill_form, upload_file, get_css_styles, take_screenshot, or evaluate_script.

Key workflows:
- Navigation: list_pages, new_page, select_page, close_page, navigate_page, wait_for.
- Interaction: click, click_at, hover, drag, fill, fill_form, type_text, press_key, upload_file, handle_dialog.
- Debugging: take_snapshot, take_screenshot, evaluate_script, list_console_messages, get_console_message, list_network_requests, get_network_request, get_css_styles, mock_network, remove_network_mock.
- Emulation & Performance: emulate (network/CPU throttling, colorScheme, geolocation, userAgent, viewport), resize_page, performance_start_trace, performance_stop_trace, performance_analyze_insight, take_heapsnapshot.`;

const LINE_SEPARATORS = new RegExp("[" + String.fromCharCode(0x2028, 0x2029) + "]", "g");

function jsLiteral(value: unknown): string {
  return JSON.stringify(value).replace(LINE_SEPARATORS, ch => "\\u" + ch.charCodeAt(0).toString(16));
}

function uidToTarget(uid: string): Target {
  const trimmed = uid.trim();
  if (/^e\d+$/.test(trimmed)) return { ref: trimmed };
  if (/^[#.[]/.test(trimmed) || trimmed.includes(">") || trimmed.includes(":")) return { selector: trimmed };
  return { label: trimmed };
}

function ensureParentFolder(filePath: string): void {
  const folder = path.dirname(filePath);
  if (!existsSync(folder) || !statSync(folder).isDirectory()) {
    throw new ToolError(`The folder ${folder} does not exist. Create it first or choose another path.`);
  }
}

function formatPages(tabs: Array<{ id: string; title: string; url: string; active: boolean }>): string[] {
  return tabs.map(
    (tab, index) => `${index}: ${clip(tab.url, 200)}${tab.title ? ` (${clip(tab.title, 80)})` : ""}${tab.active ? " [selected]" : ""}`
  );
}

function normalizeNetworkPreset(raw: string): NetworkConditionPreset {
  const key = raw.trim().toLowerCase().replace(/[\s_]+/g, "-");
  if (key === "no-emulation" || key === "online" || key === "none") return "online";
  if (key === "offline") return "offline";
  if (key === "slow-3g") return "slow-3g";
  if (key === "fast-3g" || key === "slow-4g") return "fast-3g";
  if (key === "4g" || key === "fast-4g") return "4g";
  throw new ToolError(`Unknown networkConditions "${raw}". Expected online/No emulation, offline, slow-3g, fast-3g, or 4g.`);
}

function buildDevtoolsEvalScript(fnSource: string, argUids: string[]): string {
  const argExprs = argUids.map(
    uid => `(window.__fmcp && window.__fmcp.byRef && window.__fmcp.byRef[${jsLiteral(uid)}])`
  );
  return `(function(__src, __args){
  var __s = __src.trim().replace(/;\\s*$/, "");
  var __val;
  try {
    __val = (0, eval)("(" + __s + "\\n)");
  } catch (__e) {
    if (__e instanceof SyntaxError) {
      __val = (0, eval)(__src);
    } else {
      throw __e;
    }
  }
  if (typeof __val === "function") {
    return __val.apply(null, __args);
  }
  return __val;
})(${jsLiteral(fnSource)}, [${argExprs.join(", ")}])`;
}

export function registerDevtoolsCompatTools(server: McpServer, engine: Engine): void {
  async function report(tab: Tab, headline: string[], options: { before?: PageMark; snapshot?: boolean } = {}): Promise<ToolResult> {
    const opened = await engine.syncTabs();
    const before = options.before;
    const info = await tab.refresh();
    const lines = [...engine.takeNotices(), ...headline];
    let moved = false;
    if (before && info.url !== before.url) {
      moved = true;
      lines.push("The page navigated to a new URL.");
    } else if (before && before.doc !== undefined && info.doc !== before.doc) {
      moved = true;
      lines.push("A new document loaded at the same URL.");
    }
    for (const extra of opened) {
      lines.push(`A new page opened: ${clip(extra.url, 200)}. Call list_pages / select_page to switch.`);
    }
    if (options.snapshot ?? moved) {
      const outline = await tab.outline();
      lines.push(pageHeader(tab, outline, outline.controls.length));
      if (outline.styleLimited) lines.push(STYLE_LIMITED_NOTE);
      lines.push("", outlineExcerpt(outline, ACTION_OUTLINE_CHARS, "take_snapshot"));
    } else {
      lines.push(pageHeader(tab, info));
    }
    return text(...lines);
  }

  // ---- Input (10) -----------------------------------------------------------

  // 1. click
  server.registerTool(
    "click",
    {
      title: "Click an element",
      description: 'Click (or double-click) an element identified by its uid from take_snapshot (e.g. "e4").',
      inputSchema: z.object({
        uid: z.string().min(1).max(300).describe('Element uid from take_snapshot (e.g. "e4"), CSS selector, or visible label.'),
        dblClick: z.boolean().default(false).describe("Set true to perform a double-click."),
        includeSnapshot: z.boolean().default(false).describe("Include the updated page snapshot in the response.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ uid, dblClick, includeSnapshot }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const before = tab.mark();
        const done = await tab.click(uidToTarget(uid), dblClick);
        return report(tab, [`${dblClick ? "Double-clicked" : "Clicked"} ${done.desc} (${done.ref}).`], {
          before,
          snapshot: includeSnapshot || undefined
        });
      })
  );

  // 2. click_at
  server.registerTool(
    "click_at",
    {
      title: "Click at viewport coordinates",
      description: "Click the mouse pointer at exact viewport (x, y) CSS pixel coordinates (useful for canvas or non-DOM targets).",
      inputSchema: z.object({
        x: z.number().finite().describe("Viewport X coordinate in CSS pixels."),
        y: z.number().finite().describe("Viewport Y coordinate in CSS pixels."),
        dblClick: z.boolean().default(false).describe("Set true to double-click at (x, y)."),
        button: z.enum(["left", "right", "middle"]).default("left").describe('Mouse button ("left", "right", or "middle").'),
        includeSnapshot: z.boolean().default(false).describe("Include the updated page snapshot.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ x, y, dblClick, button, includeSnapshot }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const before = tab.mark();
        await tab.mouse({ action: "click", x, y, button, clickCount: dblClick ? 2 : 1 });
        return report(tab, [`${dblClick ? "Double-clicked" : "Clicked"} at (${x}, ${y}).`], {
          before,
          snapshot: includeSnapshot || undefined
        });
      })
  );

  // 3. hover
  server.registerTool(
    "hover",
    {
      title: "Hover over an element",
      description: 'Move the mouse pointer over an element identified by its uid from take_snapshot to trigger :hover styles, tooltips, or hover menus.',
      inputSchema: z.object({
        uid: z.string().min(1).max(300).describe('Element uid from take_snapshot (e.g. "e4").'),
        includeSnapshot: z.boolean().default(false).describe("Include the updated page snapshot.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: true }
    },
    ({ uid, includeSnapshot }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const before = tab.mark();
        const done = await tab.hover(uidToTarget(uid));
        return report(tab, [`Hovered over ${done.desc} (${done.ref}).`], { before, snapshot: includeSnapshot || undefined });
      })
  );

  // 4. drag
  server.registerTool(
    "drag",
    {
      title: "Drag an element onto another",
      description: "Drag a source element (from_uid) and drop it onto a target element (to_uid), dispatching both pointer and HTML5 DataTransfer drag events.",
      inputSchema: z.object({
        from_uid: z.string().min(1).max(300).describe("Source element uid from take_snapshot."),
        to_uid: z.string().min(1).max(300).describe("Destination drop target element uid from take_snapshot."),
        includeSnapshot: z.boolean().default(false).describe("Include the updated page snapshot.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ from_uid, to_uid, includeSnapshot }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const before = tab.mark();
        const done = await tab.drag(uidToTarget(from_uid), uidToTarget(to_uid));
        return report(tab, [`Dragged ${done.sourceDesc} (${done.sourceRef}) onto ${done.targetDesc} (${done.targetRef}).`], {
          before,
          snapshot: includeSnapshot || undefined
        });
      })
  );

  // 5. fill
  server.registerTool(
    "fill",
    {
      title: "Fill an input, textarea, or select element",
      description: "Type text into an input or textarea (replacing its current content) or select an option in a <select> element identified by uid.",
      inputSchema: z.object({
        uid: z.string().min(1).max(300).describe("Element uid from take_snapshot."),
        value: z.string().max(20_000).describe("Value to fill in or option text/value to select."),
        includeSnapshot: z.boolean().default(false).describe("Include the updated page snapshot.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ uid, value, includeSnapshot }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const before = tab.mark();
        const outcomes = await tab.fillForm([{ ...uidToTarget(uid), value }], false);
        const summary = outcomes.map(o => `${o.action} ${o.desc} (${o.ref})`).join("; ");
        return report(tab, [`Successfully filled: ${summary}.`], { before, snapshot: includeSnapshot || undefined });
      })
  );

  // 6. fill_form
  server.registerTool(
    "fill_form",
    {
      title: "Fill multiple form elements",
      description: "Fill multiple form elements (textboxes, selects, checkboxes, radios) in a single call using their uid values from take_snapshot.",
      inputSchema: z.object({
        elements: z
          .array(
            z.object({
              uid: z.string().min(1).max(300).describe("Element uid from take_snapshot."),
              value: z.union([z.string().max(20_000), z.boolean()]).describe("Value to set on the element.")
            })
          )
          .min(1)
          .max(50)
          .describe("Elements to fill in."),
        includeSnapshot: z.boolean().default(false).describe("Include the updated page snapshot.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ elements, includeSnapshot }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const before = tab.mark();
        const outcomes = await tab.fillForm(
          elements.map(e => ({ ...uidToTarget(e.uid), value: e.value })),
          false
        );
        return report(
          tab,
          [`Filled ${plural(outcomes.length, "element")}:`, ...outcomes.map(o => `- ${o.action} ${o.desc} (${o.ref})`)],
          { before, snapshot: includeSnapshot || undefined }
        );
      })
  );

  // 7. type_text
  server.registerTool(
    "type_text",
    {
      title: "Type text into the focused element",
      description: "Insert text into whichever element currently has focus via CDP Input.insertText, optionally pressing a submitKey (such as Enter or Tab) afterwards.",
      inputSchema: z.object({
        text: z.string().max(20_000).describe("Text to type into the currently focused element."),
        submitKey: z.string().min(1).max(40).optional().describe('Optional key to press after typing, e.g. "Enter", "Tab", or "Escape".'),
        includeSnapshot: z.boolean().default(false).describe("Include the updated page snapshot.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ text: typed, submitKey, includeSnapshot }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const before = tab.mark();
        if (typed !== "") await tab.send("Input.insertText", { text: typed });
        if (submitKey) await tab.key(submitKey);
        await tab.settle();
        return report(tab, [`Typed "${clip(typed, 100)}"${submitKey ? ` and pressed ${submitKey}` : ""}.`], {
          before,
          snapshot: includeSnapshot || undefined
        });
      })
  );

  // 8. press_key
  server.registerTool(
    "press_key",
    {
      title: "Press a keyboard key or shortcut",
      description: 'Press a single key or modifier combination (e.g. "Enter", "Tab", "Escape", "Backspace", "ArrowDown", "Control+A").',
      inputSchema: z.object({
        key: z.string().min(1).max(40).describe('Key or shortcut to press, e.g. "Enter", "Control+A".'),
        includeSnapshot: z.boolean().default(false).describe("Include the updated page snapshot.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ key, includeSnapshot }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const before = tab.mark();
        const pressed = await tab.key(key);
        await tab.settle();
        return report(tab, [`Pressed ${pressed}.`], { before, snapshot: includeSnapshot || undefined });
      })
  );

  // 9. upload_file
  server.registerTool(
    "upload_file",
    {
      title: "Upload a file to a file input",
      description: 'Attach a local file at filePath to an <input type="file"> element identified by uid from take_snapshot.',
      inputSchema: z.object({
        uid: z.string().min(1).max(300).describe('Element uid of the <input type="file"> element.'),
        filePath: z.string().min(1).max(1000).describe("Absolute local path of the file to upload."),
        includeSnapshot: z.boolean().default(false).describe("Include the updated page snapshot.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ uid, filePath, includeSnapshot }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const before = tab.mark();
        const done = await tab.uploadFile(uidToTarget(uid), [filePath]);
        return report(tab, [`Uploaded ${done.names.join(", ")} (${done.totalBytes} B) to ${done.desc} (${done.ref}).`], {
          before,
          snapshot: includeSnapshot || undefined
        });
      })
  );

  // 10. handle_dialog
  server.registerTool(
    "handle_dialog",
    {
      title: "Handle browser JavaScript dialogs",
      description: 'Configure how alert(), confirm(), and prompt() dialogs are answered ("accept" or "dismiss", with optional promptText) and inspect recorded dialogs.',
      inputSchema: z.object({
        action: z.enum(["accept", "dismiss"]).describe('Whether to "accept" or "dismiss" dialogs.'),
        promptText: z.string().max(4000).optional().describe('Optional text to enter for window.prompt() when action="accept".')
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: false }
    },
    ({ action, promptText }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const accept = action === "accept";
        const dialogs = await tab.handleDialog({ accept, promptText: accept ? promptText : undefined, clear: false });
        const lines = [
          ...engine.takeNotices(),
          accept
            ? `Dialog handler set to accept${promptText !== undefined ? ` (promptText="${clip(promptText, 200)}")` : ""}.`
            : "Dialog handler set to dismiss."
        ];
        if (dialogs.length > 0) {
          lines.push(`Recorded dialogs (${dialogs.length}):`, ...dialogs.map(formatDialogLine));
        }
        return text(...lines);
      })
  );

  // ---- Navigation (6) -------------------------------------------------------

  // 11. list_pages
  server.registerTool(
    "list_pages",
    {
      title: "List open browser pages",
      description: "List all open pages (tabs) in the browser with their 0-based pageId, URL, title, and which page is currently selected.",
      inputSchema: z.object({}),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    () =>
      engine.exclusive(async () => {
        if (engine.isRunning) await engine.syncTabs();
        const tabs = engine.listTabs();
        if (!engine.isRunning || tabs.length === 0) return text("No pages are currently open.");
        return text(...engine.takeNotices(), `Pages (${tabs.length}):`, ...formatPages(tabs));
      })
  );

  // 12. select_page
  server.registerTool(
    "select_page",
    {
      title: "Select an open page as active",
      description: "Select an open page by its 0-based pageId (from list_pages) so subsequent tool calls operate on it.",
      inputSchema: z.object({
        pageId: z.number().int().min(0).describe("0-based pageId from list_pages.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ pageId }) =>
      engine.exclusive(async () => {
        if (!engine.isRunning) throw new ToolError("No pages are open. Call new_page first.");
        await engine.syncTabs();
        const tabs = engine.listTabs();
        const chosen = tabs[pageId];
        if (!chosen) {
          throw new ToolError(`Page ${pageId} does not exist (valid pageIds: 0-${Math.max(0, tabs.length - 1)}).`);
        }
        const tab = await engine.selectTab(chosen.id);
        const info = await tab.refresh();
        return text(...engine.takeNotices(), `Selected page ${pageId}.`, pageHeader(tab, info));
      })
  );

  // 13. new_page
  server.registerTool(
    "new_page",
    {
      title: "Open a new page",
      description: "Open a new browser page, navigate it to url, select it as the active page, and return the page list and outline.",
      inputSchema: z.object({
        url: z.string().min(1).max(8000).describe('URL to load in the new page, e.g. "https://example.com".'),
        timeout: z.number().int().min(500).max(300_000).optional().describe("Navigation timeout in milliseconds.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: true }
    },
    ({ url, timeout }) =>
      engine.exclusive(async () => {
        const address = normalizeUrl(url);
        const tab = await engine.openTab();
        try {
          await tab.navigate(address, timeout);
        } catch (error) {
          await engine.closeTab(tab.id).catch(() => undefined);
          throw error;
        }
        const tabs = engine.listTabs();
        const idx = Math.max(0, tabs.findIndex(t => t.id === tab.id));
        return report(tab, [`Opened new page ${idx} at ${clip(address, 300)}.`], { snapshot: true });
      })
  );

  // 14. close_page
  server.registerTool(
    "close_page",
    {
      title: "Close an open page",
      description: "Close an open page by its 0-based pageId (from list_pages). Closing the last remaining page stops it cleanly.",
      inputSchema: z.object({
        pageId: z.number().int().min(0).describe("0-based pageId to close.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: false }
    },
    ({ pageId }) =>
      engine.exclusive(async () => {
        if (!engine.isRunning) return text("No pages are open.");
        await engine.syncTabs();
        const tabs = engine.listTabs();
        const target = tabs[pageId];
        if (!target) throw new ToolError(`Page ${pageId} does not exist (valid pageIds: 0-${Math.max(0, tabs.length - 1)}).`);
        await engine.closeTab(target.id);
        const remaining = engine.listTabs();
        return text(
          ...engine.takeNotices(),
          `Closed page ${pageId}.`,
          remaining.length > 0 ? `Remaining pages (${remaining.length}):` : "No pages remain.",
          ...formatPages(remaining)
        );
      })
  );

  // 15. navigate_page
  server.registerTool(
    "navigate_page",
    {
      title: "Navigate, reload, or move in history",
      description: 'Navigate the selected page by type: "url" (requires url), "back", "forward", or "reload".',
      inputSchema: z.object({
        type: z.enum(["url", "back", "forward", "reload"]).default("url").describe('Navigation action: "url", "back", "forward", or "reload".'),
        url: z.string().min(1).max(8000).optional().describe('Target URL when type="url".'),
        ignoreCache: z.boolean().optional().describe('Bypass HTTP cache when type="reload".'),
        timeout: z.number().int().min(500).max(300_000).optional().describe("Navigation timeout in milliseconds.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: true }
    },
    ({ type, url, ignoreCache, timeout }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const before = tab.mark();
        if (type === "url") {
          if (!url) throw new ToolError('Provide url when navigate_page type="url".');
          const address = normalizeUrl(url);
          await tab.navigate(address, timeout);
          return report(tab, [`Navigated to ${clip(address, 300)}.`], { snapshot: true });
        }
        if (type === "back") {
          await tab.travel(-1, timeout);
          return report(tab, ["Navigated back."], { before, snapshot: true });
        }
        if (type === "forward") {
          await tab.travel(1, timeout);
          return report(tab, ["Navigated forward."], { before, snapshot: true });
        }
        if (ignoreCache) {
          await tab.emulate({ cacheDisabled: true });
          try {
            await tab.reload(timeout);
          } finally {
            await tab.emulate({ cacheDisabled: false }).catch(() => undefined);
          }
        } else {
          await tab.reload(timeout);
        }
        return report(tab, ["Reloaded the page."], { before, snapshot: true });
      })
  );

  // 16. wait_for
  server.registerTool(
    "wait_for",
    {
      title: "Wait for text to appear",
      description: "Wait until one or more text strings appear visibly on the selected page (up to timeout ms).",
      inputSchema: z.object({
        text: z.union([z.string().min(1).max(500), z.array(z.string().min(1).max(500)).min(1).max(20)]).describe("Text (or array of text strings, any of which satisfies the wait) to appear."),
        timeout: z.number().int().min(100).max(120_000).default(10_000).describe("Maximum wait duration in milliseconds.")
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: true }
    },
    ({ text: wanted, timeout }, ctx) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const targets = Array.isArray(wanted) ? wanted : [wanted];
        const started = Date.now();
        const deadline = started + timeout;
        let matched: string | undefined;
        while (Date.now() < deadline) {
          if (ctx.mcpReq.signal.aborted) throw new ToolError("The wait was cancelled.");
          for (const candidate of targets) {
            const check = await tab.verifyText(candidate);
            if (check.passed) {
              matched = candidate;
              break;
            }
          }
          if (matched !== undefined) break;
          await new Promise(resolve => setTimeout(resolve, Math.min(100, Math.max(0, deadline - Date.now()))));
        }
        const took = Date.now() - started;
        if (matched !== undefined) {
          return text(...engine.takeNotices(), `Element with text "${matched}" appeared after ${took} ms.`);
        }
        return text(...engine.takeNotices(), `Timed out after ${took} ms waiting for: ${targets.join(" | ")}.`);
      })
  );

  // ---- Emulation & Viewport (2) ---------------------------------------------

  // 17. emulate
  server.registerTool(
    "emulate",
    {
      title: "Emulate network, CPU, media, geolocation, UA, or viewport",
      description:
        "Emulate browser conditions on the selected page: networkConditions (online/No emulation, offline, slow-3g, fast-3g, 4g), cpuThrottlingRate (1-20), colorScheme (light/dark/auto), geolocation ({latitude, longitude} or null), userAgent, and viewport ({width, height, deviceScaleFactor} or null).",
      inputSchema: z.object({
        networkConditions: z.string().min(1).max(50).optional().describe('Network profile: "No emulation"/"online", "Offline", "Slow 3G", "Fast 3G", or "4G".'),
        cpuThrottlingRate: z.number().min(1).max(20).optional().describe("CPU throttling factor (1 = normal, 2-20 = Nx slowdown)."),
        colorScheme: z.enum(["light", "dark", "auto"]).optional().describe('Emulate prefers-color-scheme ("light", "dark", or "auto" to reset).'),
        geolocation: z
          .union([
            z.object({
              latitude: z.number().min(-90).max(90),
              longitude: z.number().min(-180).max(180),
              accuracy: z.number().min(0).max(1_000_000).optional()
            }),
            z.null()
          ])
          .optional()
          .describe("GPS coordinates { latitude, longitude } or null to clear geolocation override."),
        userAgent: z.string().max(1000).nullable().optional().describe("Custom User-Agent string, or null/empty to reset."),
        viewport: z
          .union([
            z.object({
              width: z.number().int().min(1).max(8192),
              height: z.number().int().min(1).max(8192),
              deviceScaleFactor: z.number().min(0.25).max(4).optional()
            }),
            z.null()
          ])
          .optional()
          .describe("Viewport dimensions { width, height, deviceScaleFactor? } or null to reset.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ networkConditions, cpuThrottlingRate, colorScheme, geolocation, userAgent, viewport }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const applied: string[] = [];
        const emuOpts: Parameters<Tab["emulate"]>[0] = {};
        if (networkConditions !== undefined) emuOpts.networkConditions = normalizeNetworkPreset(networkConditions);
        if (cpuThrottlingRate !== undefined) emuOpts.cpuThrottlingRate = cpuThrottlingRate;
        if (colorScheme !== undefined) emuOpts.colorScheme = colorScheme === "auto" ? "" : colorScheme;
        if (geolocation === null) emuOpts.clearGeolocation = true;
        else if (geolocation !== undefined) {
          emuOpts.latitude = geolocation.latitude;
          emuOpts.longitude = geolocation.longitude;
          emuOpts.accuracy = geolocation.accuracy;
        }
        if (userAgent !== undefined) emuOpts.userAgent = userAgent ?? "";
        if (Object.keys(emuOpts).length > 0) {
          applied.push(...(await tab.emulate(emuOpts)));
        }
        if (viewport === null) {
          const r = await tab.resize({ reset: true });
          applied.push(`viewport=reset(${r.width}x${r.height})`);
        } else if (viewport !== undefined) {
          const r = await tab.resize({ width: viewport.width, height: viewport.height, deviceScaleFactor: viewport.deviceScaleFactor });
          applied.push(`viewport=${r.width}x${r.height}`);
        }
        if (applied.length === 0) {
          throw new ToolError("Specify at least one emulation option (networkConditions, cpuThrottlingRate, colorScheme, geolocation, userAgent, or viewport).");
        }
        return text(...engine.takeNotices(), `Applied emulation: ${applied.join(", ")}.`);
      })
  );

  // 18. resize_page
  server.registerTool(
    "resize_page",
    {
      title: "Resize the page viewport",
      description: "Resize the selected page's viewport to the specified width and height in CSS pixels.",
      inputSchema: z.object({
        width: z.number().int().min(1).max(8192).describe("Viewport width in CSS pixels."),
        height: z.number().int().min(1).max(8192).describe("Viewport height in CSS pixels.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ width, height }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const res = await tab.resize({ width, height });
        const info = await tab.refresh();
        return text(...engine.takeNotices(), `Resized page viewport to ${res.width}x${res.height} px.`, pageHeader(tab, info));
      })
  );

  // ---- Debugging & Inspection (10) ------------------------------------------

  // 19. take_snapshot
  server.registerTool(
    "take_snapshot",
    {
      title: "Take a text snapshot of the page",
      description:
        'Capture Feather\'s compact structured text outline of the selected page with inline [label](eN) uid references. Supports optional filePath saving, offset paging, contains filtering, and CSS selector scoping.',
      inputSchema: z.object({
        verbose: z.boolean().default(false).describe("Include additional control details."),
        filePath: z.string().min(1).max(1000).optional().describe("Optional file path to save the snapshot text."),
        offset: z.number().int().min(0).default(0).describe("Line index to start from when paging."),
        contains: z.string().min(1).max(200).optional().describe("Filter lines containing this text (case-insensitive)."),
        selector: z.string().min(1).max(500).optional().describe("Optional CSS selector to scope the snapshot.")
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: true }
    },
    ({ verbose, filePath, offset, contains, selector }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const outline = await tab.outline(selector ?? "", offset > 0);
        const all = wrapLong(outline.lines);
        const needle = contains?.toLowerCase();
        const numbered = all.map((line, idx) => ({ line, idx }));
        const matching = needle === undefined ? numbered : numbered.filter(e => e.line.toLowerCase().includes(needle));
        const rendered = matching.map(e => (needle === undefined ? e.line : `${e.idx}: ${e.line}`));
        const { shown, next } = takeLines(rendered, offset, verbose ? CHARACTER_LIMIT : 12_000);
        const header = pageHeader(tab, outline, outline.controls.length);
        const lines = [...engine.takeNotices(), header];
        if (filePath !== undefined) {
          const resolved = path.resolve(filePath);
          ensureParentFolder(resolved);
          writeFileSync(resolved, [header, "", ...(rendered.length ? rendered : ["(empty)"])].join("\n"), "utf8");
          lines.push(`Saved snapshot to ${resolved}.`);
        }
        if (shown.length === 0) {
          lines.push("", rendered.length === 0 ? "(The page has no readable text.)" : `offset=${offset} is past the end (${rendered.length} lines).`);
        } else {
          lines.push(
            `Showing lines ${offset + 1}-${offset + shown.length} of ${rendered.length}.${next === undefined ? "" : ` More: offset=${next}.`}`,
            "",
            ...shown
          );
        }
        return text(...lines);
      })
  );

  // 20. take_screenshot
  server.registerTool(
    "take_screenshot",
    {
      title: "Take a screenshot of the page",
      description: `Capture a PNG screenshot of the selected page (viewport or fullPage up to ${MAX_FULL_PAGE_HEIGHT} px), optionally scrolling a target uid into view and/or saving to filePath.`,
      inputSchema: z.object({
        format: z.enum(["png", "jpeg", "webp"]).default("png").describe('Image format ("png" default; Feather captures PNG images).'),
        fullPage: z.boolean().default(false).describe(`Capture full scrollable height (up to ${MAX_FULL_PAGE_HEIGHT} px).`),
        uid: z.string().min(1).max(300).optional().describe("Optional element uid to scroll into view before capturing."),
        filePath: z.string().min(1).max(1000).optional().describe("Optional file path to save the screenshot.")
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: true }
    },
    ({ fullPage, uid, filePath }) =>
      engine.exclusive(async () => {
        let resolved: string | undefined;
        if (filePath !== undefined) {
          resolved = path.resolve(filePath);
          ensureParentFolder(resolved);
        }
        const tab = await engine.tab();
        if (uid) await tab.scroll({ target: uidToTarget(uid) });
        const shot = await tab.screenshot(fullPage);
        const info = await tab.refresh();
        const lines = [
          ...engine.takeNotices(),
          `Screenshot of ${clip(info.url, 200)}: ${shot.width}x${shot.height} px PNG, ${megabytes(shot.png.length)}.`
        ];
        if (resolved !== undefined) {
          writeFileSync(resolved, shot.png);
          lines.push(`Saved to ${resolved}.`);
        }
        if (shot.png.length > MAX_INLINE_IMAGE_BYTES) {
          if (resolved === undefined) {
            throw new ToolError(`Screenshot is ${megabytes(shot.png.length)}, too large to return inline. Pass filePath to write to disk.`);
          }
          lines.push("Image is too large to return inline; inspect the saved file.");
          return text(...lines);
        }
        return {
          content: [
            { type: "text", text: lines.join("\n") },
            { type: "image", data: shot.png.toString("base64"), mimeType: "image/png" }
          ]
        };
      })
  );

  // 21. evaluate_script
  server.registerTool(
    "evaluate_script",
    {
      title: "Evaluate JavaScript in the page",
      description:
        'Execute a JavaScript function (e.g. "() => document.title" or "(el) => el.innerText" with args: [{ uid }]) or expression inside the selected page and return its JSON-serialized result.',
      inputSchema: z.object({
        function: z.string().min(1).max(100_000).describe('JavaScript function or expression to evaluate, e.g. "() => document.title".'),
        args: z
          .array(z.object({ uid: z.string().min(1).max(300) }))
          .max(10)
          .optional()
          .describe("Optional array of { uid } element references passed as arguments to the function.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ function: fnSource, args }, ctx) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const resolvedRefs: string[] = [];
        for (const arg of args ?? []) {
          const ctrl = await tab.call<{ ref: string }>("describeControl", uidToTarget(arg.uid));
          resolvedRefs.push(ctrl.ref);
        }
        const script = buildDevtoolsEvalScript(fnSource, resolvedRefs);
        const value = await tab.evaluate(script, 10_000, ctx.mcpReq.signal);
        let shown = formatValue(value);
        let note: string | undefined;
        if (shown.length > CHARACTER_LIMIT) {
          note = `Result truncated to ${CHARACTER_LIMIT} of ${shown.length} characters.`;
          shown = shown.slice(0, CHARACTER_LIMIT);
        }
        return text(...engine.takeNotices(), note, shown === "" ? '(empty string "")' : shown);
      })
  );

  // 22. list_console_messages
  server.registerTool(
    "list_console_messages",
    {
      title: "List console messages",
      description: "List console messages and uncaught exceptions captured on the selected page, with optional types filter and pagination.",
      inputSchema: z.object({
        types: z.array(z.string().min(1).max(30)).optional().describe('Optional list of console message levels to include, e.g. ["error", "warn"].'),
        pageSize: z.number().int().min(1).max(500).default(100).describe("Maximum messages per page."),
        pageIdx: z.number().int().min(0).default(0).describe("0-based page index.")
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ types, pageSize, pageIdx }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const all = await tab.consoleMessages(false);
        const want = types?.length
          ? new Set(types.map(t => (t.toLowerCase() === "warn" ? "warning" : t.toLowerCase())))
          : undefined;
        const filtered = want
          ? all.filter(m => want.has(m.level.toLowerCase() === "warn" ? "warning" : m.level.toLowerCase()))
          : all;
        const start = pageIdx * pageSize;
        const shown = filtered.slice(start, start + pageSize);
        if (shown.length === 0) {
          return text(...engine.takeNotices(), filtered.length === 0 ? "No console messages recorded." : `No messages on page ${pageIdx}.`);
        }
        return text(
          ...engine.takeNotices(),
          `Showing ${start + 1}-${start + shown.length} of ${filtered.length} console message(s). Call get_console_message with msgid for full details.`,
          ...shown.map(formatConsoleLine)
        );
      })
  );

  // 23. get_console_message
  server.registerTool(
    "get_console_message",
    {
      title: "Get full console message details",
      description: "Get full untruncated details (level, timestamp, location, text, stack trace) for a specific console message by its numeric msgid.",
      inputSchema: z.object({
        msgid: z.number().int().min(1).describe("Numeric console message id from list_console_messages.")
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ msgid }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const entry = await tab.consoleMessage(msgid);
        if (!entry) throw new ToolError(`No console message with msgid ${msgid}. Call list_console_messages to see available ids.`);
        return text(...engine.takeNotices(), ...formatConsoleDetail(entry));
      })
  );

  // 24. list_network_requests
  server.registerTool(
    "list_network_requests",
    {
      title: "List network requests",
      description: "List HTTP/HTTPS network requests recorded on the selected page, with optional resourceTypes filtering and pagination.",
      inputSchema: z.object({
        resourceTypes: z.array(z.string().min(1).max(40)).optional().describe('Optional filter by type, e.g. ["document", "fetch", "xhr", "script", "stylesheet", "image"].'),
        pageSize: z.number().int().min(1).max(500).default(100).describe("Maximum requests per page."),
        pageIdx: z.number().int().min(0).default(0).describe("0-based page index.")
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ resourceTypes, pageSize, pageIdx }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const all = await tab.networkRequests(false);
        const want = resourceTypes?.length ? new Set(resourceTypes.map(r => r.toLowerCase())) : undefined;
        const filtered = want
          ? all.filter(entry => {
              if (!entry.isSubresource && want.has("document")) return true;
              const ct = (entry.contentType ?? "").toLowerCase();
              if (ct.includes("json") && (want.has("fetch") || want.has("xhr"))) return true;
              if (ct.includes("javascript") && want.has("script")) return true;
              if (ct.includes("css") && want.has("stylesheet")) return true;
              if (ct.startsWith("image/") && want.has("image")) return true;
              return want.has("other") || (entry.isSubresource && (want.has("fetch") || want.has("xhr")));
            })
          : all;
        const start = pageIdx * pageSize;
        const shown = filtered.slice(start, start + pageSize);
        if (shown.length === 0) {
          return text(...engine.takeNotices(), filtered.length === 0 ? "No network requests recorded." : `No requests on page ${pageIdx}.`);
        }
        return text(
          ...engine.takeNotices(),
          `Showing ${start + 1}-${start + shown.length} of ${filtered.length} network request(s). Call get_network_request with reqid for headers and body.`,
          ...shown.map(formatNetworkLine)
        );
      })
  );

  // 25. get_network_request
  server.registerTool(
    "get_network_request",
    {
      title: "Get full network request details",
      description: "Inspect a single network request by numeric reqid (from list_network_requests), including request/response headers and response body preview.",
      inputSchema: z.object({
        reqid: z.number().int().min(1).describe("Numeric request id from list_network_requests.")
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ reqid }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const detail = await tab.networkRequest(reqid);
        if (!detail) throw new ToolError(`No network request with reqid ${reqid}. Call list_network_requests to see available ids.`);
        return text(...engine.takeNotices(), ...formatNetworkDetail(detail, true, 8_000));
      })
  );

  // 26. get_css_styles
  server.registerTool(
    "get_css_styles",
    {
      title: "Inspect computed CSS styles",
      description: "Read computed CSS styles (window.getComputedStyle) and bounding box metrics for an element identified by uid from take_snapshot.",
      inputSchema: z.object({
        uid: z.string().min(1).max(300).describe('Element uid from take_snapshot (e.g. "e4"), CSS selector, or label.'),
        properties: z.array(z.string().min(1).max(100)).max(200).optional().describe('Optional list of CSS property names to return, e.g. ["color", "display", "font-size"].'),
        all: z.boolean().default(false).describe("Return every non-empty computed CSS property when properties is omitted.")
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ uid, properties, all }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const res = await tab.getStyles(uidToTarget(uid), properties, all);
        return text(...engine.takeNotices(), ...formatStylesResult(res));
      })
  );

  // 27. mock_network
  server.registerTool(
    "mock_network",
    {
      title: "Mock or intercept matching network requests",
      description:
        'Register a network mock rule matching urlPattern (glob with * and ?) to fulfill with synthetic status/headers/body, abort with errorReason, or continue with extra headers.',
      inputSchema: z.object({
        urlPattern: z.string().min(1).max(1000).describe('Glob URL pattern to intercept, e.g. "*/api/*".'),
        action: z.enum(["fulfill", "abort", "continue"]).default("fulfill").describe('Interception action: "fulfill", "abort", or "continue".'),
        status: z.number().int().min(100).max(599).optional().describe('HTTP status code for action="fulfill" (default 200).'),
        headers: z.record(z.string().min(1).max(200), z.string().max(8000)).optional().describe("Response headers (fulfill) or request headers (continue)."),
        body: z.string().max(2_000_000).optional().describe('UTF-8 response body for action="fulfill".'),
        errorReason: z.string().min(1).max(100).optional().describe('Error reason for action="abort" (default "Failed").')
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ urlPattern, action, status, headers, body, errorReason }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const active = await tab.addMockRule({ urlPattern, action, status, headers, body, errorReason });
        return text(
          ...engine.takeNotices(),
          `Registered network mock (${action}) for "${urlPattern}". Active mocks: ${active.length}.`
        );
      })
  );

  // 28. remove_network_mock
  server.registerTool(
    "remove_network_mock",
    {
      title: "Remove network mock rules",
      description: "Remove a network mock matching urlPattern, or clear all active network mocks when urlPattern is omitted.",
      inputSchema: z.object({
        urlPattern: z.string().min(1).max(1000).optional().describe("Exact urlPattern to remove. Omit to remove all network mocks.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ urlPattern }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const removed = await tab.removeMockRules(urlPattern);
        return text(
          ...engine.takeNotices(),
          removed > 0
            ? `Removed ${plural(removed, "network mock")}. Remaining mocks: ${tab.listMockRules().length}.`
            : "No matching network mocks were active."
        );
      })
  );

  // ---- Performance & Memory (4) ---------------------------------------------

  // 29. performance_start_trace
  server.registerTool(
    "performance_start_trace",
    {
      title: "Start a performance trace",
      description:
        "Start recording a Chrome DevTools performance trace via CDP Tracing.start. Set reload=true to reload the page and record page load; set autoStop=true to stop automatically once reload completes.",
      inputSchema: z.object({
        reload: z.boolean().default(false).describe("Reload the page right after starting the trace to record load performance."),
        autoStop: z.boolean().default(false).describe("Automatically stop the trace after the reload finishes and return the trace summary."),
        filePath: z.string().min(1).max(1000).optional().describe("Optional path to write trace JSON when autoStop=true.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: false }
    },
    ({ reload, autoStop, filePath }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const started = await tab.traceStart({ reload });
        if (autoStop) {
          const summary = await tab.traceStop(filePath);
          return text(...engine.takeNotices(), ...formatTraceSummary(summary));
        }
        return text(
          ...engine.takeNotices(),
          `Performance trace started${started.reloaded ? " (page reloaded)" : ""}. Call performance_stop_trace when finished.`
        );
      })
  );

  // 30. performance_stop_trace
  server.registerTool(
    "performance_stop_trace",
    {
      title: "Stop the performance trace",
      description: "Stop the active Chrome DevTools performance trace, optionally save the trace JSON to filePath, and return duration, event count, long tasks, and top events.",
      inputSchema: z.object({
        filePath: z.string().min(1).max(1000).optional().describe("Optional file path to save the raw Chrome trace JSON.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: false }
    },
    ({ filePath }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const summary = await tab.traceStop(filePath);
        return text(...engine.takeNotices(), ...formatTraceSummary(summary));
      })
  );

  // 31. performance_analyze_insight
  server.registerTool(
    "performance_analyze_insight",
    {
      title: "Analyze performance insights and Web Vitals",
      description:
        "Analyze Navigation Timing, Paint Timing (FP/FCP/LCP), CLS, slowest resources, DOM node count, V8 JS heap usage, and recent trace long tasks to surface actionable performance insights.",
      inputSchema: z.object({
        insightName: z.string().min(1).max(200).optional().describe("Optional specific insight category to focus on (e.g. LCP, CLS, TTFB, DOM, resources).")
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ insightName }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const perf = await tab.performanceInsights();
        const lines = formatPerformanceInsights(perf);
        if (insightName) lines.unshift(`Requested focus: ${insightName}`);
        return text(...engine.takeNotices(), ...lines);
      })
  );

  // 32. take_heapsnapshot
  server.registerTool(
    "take_heapsnapshot",
    {
      title: "Take a V8 heap snapshot",
      description: "Capture a V8 heap snapshot of the selected page via CDP HeapProfiler.takeHeapSnapshot, write it to filePath (or a temporary .heapsnapshot file), and return node/edge/memory summary.",
      inputSchema: z.object({
        filePath: z.string().min(1).max(1000).optional().describe("Optional file path to save the .heapsnapshot file.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: false }
    },
    ({ filePath }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const snap = await tab.heapSnapshot(filePath);
        return text(...engine.takeNotices(), ...formatHeapSnapshot(snap));
      })
  );
}
