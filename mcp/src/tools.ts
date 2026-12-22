/** The tools this server offers, and how their results are worded for a model. */
import { existsSync, readFileSync, statSync, writeFileSync } from "node:fs";
import path from "node:path";

import type { McpServer } from "@modelcontextprotocol/server";
import * as z from "zod/v4";

import { ACTION_OUTLINE_CHARS, CHARACTER_LIMIT, MAX_FULL_PAGE_HEIGHT, MAX_INLINE_IMAGE_BYTES } from "./config.js";
import type { Engine, EngineStatus, StorageState } from "./engine.js";
import {
  type ComputedStylesResult,
  type ConsoleEntry,
  type Control,
  type DialogEntry,
  type EncodedValue,
  type FillField,
  type HeapSnapshotResult,
  type NetworkEntry,
  type NetworkEntryDetail,
  type NetworkMockRule,
  type Outline,
  type PageInfo,
  type PageMark,
  type PerformanceInsights,
  type Tab,
  type Target,
  ToolError,
  type TraceSummary
} from "./tab.js";

export type Content = { type: "text"; text: string } | { type: "image"; data: string; mimeType: string };
export interface ToolResult {
  [key: string]: unknown;
  content: Content[];
  structuredContent?: Record<string, unknown>;
}

const ResponseFormat = z
  .enum(["markdown", "json"])
  .default("markdown")
  .describe("'markdown' for readable text (default), 'json' for structured data");

const tabId = z
  .string()
  .regex(/^t\d+$/, 'Tab ids look like "t1"')
  .optional()
  .describe('Tab to act on, e.g. "t2" (see feather_list_tabs). Leave out to use the active tab.');

const targetFields = {
  ref: z
    .string()
    .regex(/^e\d+$/, 'Refs look like "e12"')
    .optional()
    .describe('Element ref from the page outline, e.g. "e12". The most reliable way to point at an element.'),
  selector: z.string().min(1).max(500).optional().describe('CSS selector, e.g. "#login button[type=submit]". The first match is used.'),
  label: z
    .string()
    .min(1)
    .max(200)
    .optional()
    .describe('Visible label of a link, button or field, e.g. "Sign in". Case-insensitive; an exact match wins over a partial one, the first match is used.')
};

const includeSnapshot = z
  .boolean()
  .optional()
  .describe("Append the page outline to the result. Default: only when the action moved the tab to a different address.");

const timeoutMs = (what: string, fallback: string) =>
  z.number().int().min(500).max(300_000).optional().describe(`How long ${what} may take, in milliseconds. Default ${fallback}.`);

export function text(...lines: Array<string | undefined | false>): ToolResult {
  return { content: [{ type: "text", text: lines.filter((line): line is string => typeof line === "string").join("\n") }] };
}

function json(data: Record<string, unknown>): ToolResult {
  return { content: [{ type: "text", text: JSON.stringify(data, null, 2) }], structuredContent: data };
}

export function clip(value: string, max: number): string {
  return value.length > max ? `${value.slice(0, max - 1)}\u2026` : value;
}

export function plural(count: number, noun: string, many = `${noun}s`): string {
  return `${count} ${count === 1 ? noun : many}`;
}

export function megabytes(bytes: number): string {
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/** Exactly one of ref / selector / label, or an error that says so. */
function oneTarget(args: { ref?: string | undefined; selector?: string | undefined; label?: string | undefined }, purpose: string): Target {
  const given = [args.ref, args.selector, args.label].filter(value => value !== undefined).length;
  if (given !== 1) {
    throw new ToolError(`Say which element to ${purpose} with exactly one of ref, selector or label (got ${given}). Refs come from the page outline, e.g. ref: "e12".`);
  }
  if (args.ref !== undefined) return { ref: args.ref };
  if (args.selector !== undefined) return { selector: args.selector };
  return { label: args.label as string };
}

function optionalTarget(args: { ref?: string | undefined; selector?: string | undefined; label?: string | undefined }): Target | undefined {
  const given = [args.ref, args.selector, args.label].filter(value => value !== undefined).length;
  if (given === 0) return undefined;
  return oneTarget(args, "scroll to");
}

export function normalizeUrl(raw: string): string {
  const input = raw.trim();
  if (/^about:blank$/i.test(input) || /^data:/i.test(input)) return input;
  let candidate: string;
  const scheme = /^([a-z][a-z0-9+.-]*):\/\//i.exec(input)?.[1]?.toLowerCase();
  if (scheme !== undefined) {
    if (scheme !== "http" && scheme !== "https") {
      throw new ToolError(`Feather can open http and https addresses (plus about:blank and data: pages), not ${scheme}:// ones.`);
    }
    candidate = input;
  } else if (/^(file|javascript|vbscript|chrome|edge|view-source|ftp|mailto|tel|blob|ws|wss):/i.test(input)) {
    throw new ToolError(`Feather can open http and https addresses (plus about:blank and data: pages), not "${input.slice(0, input.indexOf(":") + 1)}" ones.`);
  } else if (/^(localhost|127\.\d+\.\d+\.\d+|\[::1\])(:\d+)?([/?#]|$)/i.test(input)) {
    candidate = `http://${input}`;
  } else {
    candidate = `https://${input}`;
  }
  try {
    const parsed = new URL(candidate);
    if (!parsed.hostname) throw new Error("no host");
  } catch {
    throw new ToolError(`"${clip(input, 200)}" is not a web address. Give a full address such as https://example.com/page.`);
  }
  return candidate;
}

export const STYLE_LIMITED_NOTE =
  "Note: Feather was too slow at computing this page's styles to tell hidden parts from visible ones, so the outline may include menus, dialogs and other text that is not actually shown.";

function scrollNote(info: PageInfo): string {
  const max = Math.max(0, info.scrollHeight - info.viewportHeight);
  if (max === 0) return "fits in one screen";
  if (info.scrollY <= 0) return `at the top of ${info.scrollHeight} px`;
  if (info.scrollY >= max) return `at the bottom of ${info.scrollHeight} px`;
  return `scrolled ${info.scrollY} of ${max} px`;
}

export function pageHeader(tab: Tab, info: PageInfo, controls?: number): string {
  const facts = [`Tab ${tab.id}`, scrollNote(info)];
  if (controls !== undefined) facts.push(plural(controls, "control"));
  return [`Page: ${info.title ? clip(info.title, 200) : "(no title)"}`, `URL: ${clip(info.url, 300)}`, facts.join(" \u00b7 ")].join("\n");
}

/** Breaks very long lines at spaces so paging by line never has to cut one. */
export function wrapLong(lines: string[], max = 3000): string[] {
  const out: string[] = [];
  for (const line of lines) {
    if (line.length <= max || line.startsWith("```")) {
      out.push(line);
      continue;
    }
    let rest = line;
    while (rest.length > max) {
      const at = rest.lastIndexOf(" ", max);
      const cut = at > max / 2 ? at : max;
      out.push(rest.slice(0, cut));
      rest = rest.slice(cut).trimStart();
    }
    if (rest) out.push(rest);
  }
  return out;
}

/** Takes whole lines from `offset` until `maxChars` is used up (always at least one). */
export function takeLines(lines: string[], offset: number, maxChars: number): { shown: string[]; next: number | undefined } {
  const shown: string[] = [];
  let used = 0;
  let index = offset;
  while (index < lines.length) {
    const line = lines[index] as string;
    if (shown.length > 0 && used + line.length + 1 > maxChars) break;
    shown.push(line);
    used += line.length + 1;
    index++;
  }
  return { shown, next: index < lines.length ? index : undefined };
}

function controlLine(control: Control): string {
  let line = `${control.ref} ${control.type ? `${control.kind}(${control.type})` : control.kind} "${control.label}"`;
  if (control.value !== undefined && control.value !== "") line += ` = "${control.value}"`;
  if (control.checked === true) line += " (checked)";
  if (control.disabled) line += " (disabled)";
  if (control.href) line += ` -> ${clip(control.href, 200)}`;
  if (control.options?.length) line += ` options: ${control.options.join(" | ")}`;
  return line;
}

export function outlineExcerpt(outline: Outline, maxChars: number, snapshotTool = "feather_snapshot"): string {
  const lines = wrapLong(outline.lines);
  if (lines.length === 0) return "(The page has no readable text.)";
  const { shown, next } = takeLines(lines, 0, maxChars);
  const more = next === undefined ? "" : `\n\u2026 ${plural(lines.length - next, "more line")}: call ${snapshotTool} with offset=${next}, or with contains="\u2026" to search the page.`;
  return shown.join("\n") + more;
}

export function formatValue(value: EncodedValue): string {
  switch (value.t) {
    case "null":
    case "undefined":
      return value.t;
    case "string":
      return value.v;
    case "number":
    case "boolean":
      return String(value.v);
    case "json":
      try {
        return JSON.stringify(JSON.parse(value.j) as unknown, null, 2);
      } catch {
        return value.j;
      }
    case "element":
      return `${value.s} (ref ${value.ref})`;
    case "list": {
      const rows = value.items.map((item, index) => `${index}: ${formatValue(item)}`);
      if (value.total > value.items.length) rows.push(`\u2026 ${value.total - value.items.length} more`);
      return rows.length ? rows.join("\n") : "(empty list)";
    }
    case "other":
      return value.s;
  }
}

export function formatConsoleLine(entry: ConsoleEntry): string {
  return `#${entry.id} [${entry.level}] ${clip(entry.text, 600)}`;
}

export function formatConsoleDetail(entry: ConsoleEntry): string[] {
  const loc = entry.lineNumber !== undefined ? `:${entry.lineNumber}${entry.columnNumber !== undefined ? `:${entry.columnNumber}` : ""}` : "";
  const lines = [
    `Console message #${entry.id} [${entry.level}]`,
    `Time: ${new Date(entry.timestampMs).toISOString()} (${entry.timestampMs})`,
    `Location: ${entry.url}${loc}`,
    "",
    entry.text
  ];
  if (entry.stackTrace) {
    lines.push("", "Stack trace:", entry.stackTrace);
  }
  return lines;
}

export function formatNetworkDetail(detail: NetworkEntryDetail, includeBody: boolean, maxBodyChars: number): string[] {
  const rawBody = includeBody ? detail.bodyPreview : undefined;
  const bodyTruncated = rawBody !== undefined && rawBody.length > maxBodyChars;
  const body = rawBody !== undefined ? rawBody.slice(0, maxBodyChars) : undefined;
  const lines = [
    `Request #${detail.id}: ${detail.method} ${detail.url}`,
    detail.finalUrl !== detail.url ? `Final URL: ${detail.finalUrl}` : undefined,
    `Status: ${detail.blocked ? "BLOCKED" : `${detail.status} ${detail.statusText}`.trim()} · ${detail.durationMs} ms · req ${detail.requestBytes} B / res ${detail.responseBytes} B${detail.contentType ? ` · ${detail.contentType}` : ""}`,
    detail.error ? `Error: ${detail.error}` : undefined,
    "",
    `Request headers (${detail.requestHeaders.length}):`,
    ...(detail.requestHeaders.length ? detail.requestHeaders.map(h => `  ${h.name}: ${clip(h.value, 300)}`) : ["  (none)"]),
    "",
    `Response headers (${detail.responseHeaders.length}):`,
    ...(detail.responseHeaders.length ? detail.responseHeaders.map(h => `  ${h.name}: ${clip(h.value, 300)}`) : ["  (none)"])
  ].filter((line): line is string => typeof line === "string");
  if (includeBody) {
    lines.push("");
    if (body === undefined) {
      lines.push("Response body preview: (unavailable — binary or empty response)");
    } else {
      lines.push(`Response body preview${bodyTruncated ? ` (first ${maxBodyChars} of ${rawBody?.length} chars)` : ""}:`, body);
    }
  }
  return lines;
}

export function formatStylesResult(res: ComputedStylesResult): string[] {
  const lines = [
    `Styles for ${res.desc} (${res.ref}, <${res.tag}>)`,
    `Box: x=${res.rect.x}, y=${res.rect.y}, width=${res.rect.width}, height=${res.rect.height} px`,
    `Showing ${Object.keys(res.styles).length} of ${res.totalProperties} computed properties:`,
    ...Object.entries(res.styles).map(([k, v]) => `  ${k}: ${v}`)
  ];
  return lines;
}

export function formatTraceSummary(summary: TraceSummary): string[] {
  const lines = [
    `Stopped performance trace: ${summary.eventCount} events over ${summary.durationMs} ms.`,
    `Categories: ${summary.categories}`,
    `Long tasks (>50 ms): ${summary.longTasks}${summary.dataLossOccurred ? " (buffer data loss occurred)" : ""}`
  ];
  if (summary.savedPath) lines.push(`Saved trace JSON to ${summary.savedPath}.`);
  if (summary.topEvents.length > 0) {
    lines.push("Top trace events:");
    for (const ev of summary.topEvents) {
      lines.push(`  - ${ev.name}: ${ev.count} calls (${ev.totalMs} ms)`);
    }
  }
  return lines;
}

export function formatPerformanceInsights(perf: PerformanceInsights): string[] {
  const lines = [`Performance insights for ${clip(perf.url, 200)}`];
  const navParts: string[] = [];
  if (perf.navigation.dnsMs !== undefined) navParts.push(`DNS ${perf.navigation.dnsMs} ms`);
  if (perf.navigation.tcpMs !== undefined) navParts.push(`TCP ${perf.navigation.tcpMs} ms`);
  if (perf.navigation.ttfbMs !== undefined) navParts.push(`TTFB ${perf.navigation.ttfbMs} ms`);
  if (perf.navigation.domInteractiveMs !== undefined) navParts.push(`DOMInteractive ${perf.navigation.domInteractiveMs} ms`);
  if (perf.navigation.domContentLoadedMs !== undefined) navParts.push(`DCL ${perf.navigation.domContentLoadedMs} ms`);
  if (perf.navigation.loadEventMs !== undefined) navParts.push(`Load ${perf.navigation.loadEventMs} ms`);
  if (navParts.length > 0) lines.push(`Navigation: ${navParts.join(" · ")}`);

  const paintParts: string[] = [];
  if (perf.paint.firstPaintMs !== undefined) paintParts.push(`FP ${perf.paint.firstPaintMs} ms`);
  if (perf.paint.firstContentfulPaintMs !== undefined) paintParts.push(`FCP ${perf.paint.firstContentfulPaintMs} ms`);
  if (perf.paint.largestContentfulPaintMs !== undefined) paintParts.push(`LCP ${perf.paint.largestContentfulPaintMs} ms`);
  if (perf.paint.cls !== undefined) paintParts.push(`CLS ${perf.paint.cls}`);
  if (paintParts.length > 0) lines.push(`Paint & Vitals: ${paintParts.join(" · ")}`);

  lines.push(
    `DOM: ${perf.dom.nodeCount} nodes (${perf.dom.scripts} scripts, ${perf.dom.stylesheets} stylesheets, ${perf.dom.images} images)`
  );
  lines.push(
    `Resources: ${perf.resources.totalCount} loaded, ${(perf.resources.totalTransferBytes / 1024).toFixed(1)} KB transferred`
  );
  if (perf.heap.usedBytes !== undefined) {
    lines.push(
      `JS Heap: ${megabytes(perf.heap.usedBytes)} used${perf.heap.totalBytes !== undefined ? ` / ${megabytes(perf.heap.totalBytes)} total` : ""}`
    );
  }
  if (perf.resources.slowest.length > 0) {
    lines.push("Slowest resources:");
    for (const r of perf.resources.slowest.slice(0, 5)) {
      lines.push(`  - [${r.initiatorType}] ${clip(r.name, 140)} (${r.durationMs} ms, ${(r.transferSize / 1024).toFixed(1)} KB)`);
    }
  }
  if (perf.lastTrace) {
    lines.push(`Last trace: ${perf.lastTrace.eventCount} events in ${perf.lastTrace.durationMs} ms (${perf.lastTrace.longTasks} long tasks)`);
  }
  lines.push("Insights:", ...perf.insights.map(i => `  - ${i}`));
  return lines;
}

export function formatHeapSnapshot(snap: HeapSnapshotResult): string[] {
  const lines = [
    `Saved V8 heap snapshot to ${snap.path} (${megabytes(snap.sizeBytes)}).`
  ];
  if (snap.nodeCount !== undefined || snap.edgeCount !== undefined) {
    lines.push(`Graph: ${snap.nodeCount ?? "?"} nodes, ${snap.edgeCount ?? "?"} edges.`);
  }
  if (snap.usedHeapBytes !== undefined) {
    lines.push(`JS Heap usage: ${megabytes(snap.usedHeapBytes)} used${snap.totalHeapBytes !== undefined ? ` / ${megabytes(snap.totalHeapBytes)} total` : ""}.`);
  }
  return lines;
}

const TOOL_MODIFIER_BITS: Record<string, number> = {
  alt: 1,
  control: 2,
  ctrl: 2,
  meta: 4,
  shift: 8,
  controlormeta: process.platform === "darwin" ? 4 : 2
};

export function encodeModifiers(modifiers: readonly string[] | undefined): number {
  if (!modifiers || modifiers.length === 0) return 0;
  let mask = 0;
  for (const mod of modifiers) mask |= TOOL_MODIFIER_BITS[mod.toLowerCase()] ?? 0;
  return mask;
}

export function formatDialogLine(entry: DialogEntry): string {
  const outcome = entry.kind === "prompt"
    ? entry.accepted
      ? `accepted -> "${clip(entry.response ?? "", 200)}"`
      : "dismissed (null)"
    : entry.accepted
      ? "accepted"
      : "dismissed";
  const def = entry.defaultValue !== undefined ? ` (default "${clip(entry.defaultValue, 100)}")` : "";
  return `#${entry.id} ${entry.kind}("${clip(entry.message, 300)}")${def} -> ${outcome}`;
}

export function formatNetworkLine(entry: NetworkEntry): string {
  const status = entry.blocked ? "BLOCKED" : entry.status > 0 ? String(entry.status) : "ERR";
  const ct = entry.contentType ? ` ${entry.contentType.split(";")[0]}` : "";
  const err = entry.error ? ` — ${clip(entry.error, 140)}` : "";
  const size = entry.responseBytes >= 1024 ? `${(entry.responseBytes / 1024).toFixed(1)} KB` : `${entry.responseBytes} B`;
  return `#${entry.id} ${entry.method} ${status} ${clip(entry.url, 220)} (${size}, ${entry.durationMs} ms${ct})${err}`;
}

function statusText(status: EngineStatus): string {
  if (!status.running) {
    return [
      "Feather is not running. It starts automatically on the first browsing call (for example feather_navigate).",
      status.executableFound ? `Executable: ${status.executable}` : `Problem: ${status.executable}`
    ].join("\n");
  }
  const lines = [
    `Feather is running: ${status.product ?? "Feather"}, process ${status.pid}, up ${status.uptimeSeconds} s.`,
    `Executable: ${status.executable}`,
    `Profile: ${status.profileDir} (${status.temporaryProfile ? "temporary: cookies and storage are discarded when Feather stops" : "kept between runs"})`,
    `CDP endpoint: ${status.cdpEndpoint}`
  ];
  if (status.memory) {
    lines.push(
      `Memory: ${megabytes(status.memory.totalBytes)} ${process.platform === "linux" ? "in RAM" : "working set (memory shared between processes counts more than once)"} in ${plural(status.memory.processes, "process", "processes")} (browser ${megabytes(status.memory.browserBytes)}, tabs ${megabytes(status.memory.tabBytes)})`
    );
  }
  lines.push(`Tabs: ${status.tabs.length}`);
  for (const tab of status.tabs) lines.push(`- ${tab.id}${tab.active ? " (active)" : ""}: ${tab.title ? clip(tab.title, 100) : "(no title)"} \u2014 ${clip(tab.url, 200)}`);
  return lines.join("\n");
}

export function registerTools(server: McpServer, engine: Engine): void {
  /** What every page-changing tool reports: what happened, where the tab is now, and optionally the outline. */
  async function report(tab: Tab, headline: string[], options: { before?: PageMark; snapshot: boolean | undefined }): Promise<ToolResult> {
    const opened = await engine.syncTabs();
    const before = options.before;
    const info = await tab.refresh();
    const lines = [...engine.takeNotices(), ...headline];
    // `before` is given by tools that act on a page, to say whether the action replaced it.
    let moved = false;
    if (before && info.url !== before.url) {
      moved = true;
      lines.push("The tab is now at a different address.");
    } else if (before && before.doc !== undefined && info.doc !== before.doc) {
      moved = true;
      lines.push("A new page loaded at the same address.");
    }
    for (const extra of opened) lines.push(`A new tab opened: ${extra.id} \u2014 ${clip(extra.url, 200)}. Switch to it with feather_select_tab.`);
    if (options.snapshot ?? moved) {
      const outline = await tab.outline();
      lines.push(pageHeader(tab, outline, outline.controls.length));
      if (outline.styleLimited) lines.push(STYLE_LIMITED_NOTE);
      lines.push("", outlineExcerpt(outline, ACTION_OUTLINE_CHARS));
    } else {
      lines.push(pageHeader(tab, info));
    }
    return text(...lines);
  }

  // ---- Navigation -----------------------------------------------------------

  server.registerTool(
    "feather_navigate",
    {
      title: "Open a web page",
      description: `Open a web address in the Feather browser and read the page.

Loads the address in the active tab (or a new tab) and returns the page title, the final address after redirects, and the start of the page outline: the page's text in reading order, with every link, button and form field marked inline as [label](eN). Pass an eN ref to feather_click, feather_type or feather_select_option to act on that element. Feather starts by itself on the first call.

For the rest of a long page, or to search it, use feather_snapshot. To return to the previous page use feather_go_back.

Examples:
  - "Open the Rust homepage" -> url="https://www.rust-lang.org"
  - "Search the web for X" -> url="https://html.duckduckgo.com/html/?q=X"
  - "Open this in a second tab" -> url="...", new_tab=true`,
      inputSchema: z.strictObject({
        url: z.string().min(1).max(8000).describe('Address to open, e.g. "https://example.com/docs". "https://" is added when the scheme is missing.'),
        new_tab: z.boolean().default(false).describe("Open the address in a new tab, which becomes the active tab, instead of replacing the current page."),
        tab_id: tabId,
        include_snapshot: z.boolean().default(true).describe("Append the start of the page outline to the result. Set false when only the title and address matter."),
        timeout_ms: timeoutMs("the page load", "45000")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: true }
    },
    ({ url, new_tab, tab_id, include_snapshot, timeout_ms }) =>
      engine.exclusive(async () => {
        const address = normalizeUrl(url);
        if (new_tab && tab_id !== undefined) throw new ToolError("Give either new_tab or tab_id, not both.");
        const tab = new_tab ? await engine.openTab() : await engine.tab(tab_id);
        try {
          await tab.navigate(address, timeout_ms);
        } catch (error) {
          // A tab opened just for this address would otherwise linger, blank.
          if (new_tab) await engine.closeTab(tab.id).catch(() => undefined);
          throw error;
        }
        return report(tab, [`Opened ${clip(address, 300)}${new_tab ? ` in new tab ${tab.id}` : ""}.`], { snapshot: include_snapshot });
      })
  );

  const historyTool = (name: string, title: string, step: -1 | 1, description: string): void => {
    server.registerTool(
      name,
      {
        title,
        description,
        inputSchema: z.strictObject({ tab_id: tabId, include_snapshot: includeSnapshot, timeout_ms: timeoutMs("the page load", "45000") }),
        annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: true }
      },
      ({ tab_id, include_snapshot, timeout_ms }) =>
        engine.exclusive(async () => {
          const tab = await engine.tab(tab_id);
          const before = tab.mark();
          await tab.travel(step, timeout_ms);
          return report(tab, [step < 0 ? "Went back one page." : "Went forward one page."], { before, snapshot: include_snapshot });
        })
    );
  };
  server.registerTool(
    "feather_set_content",
    {
      title: "Load HTML directly into a tab",
      description: `Load raw HTML markup directly into the tab without fetching from a URL, and return the page outline.

Useful for testing HTML snippets, rendering generated reports before calling feather_pdf or feather_screenshot, or reproducing a markup issue offline. Scripts inside the HTML execute immediately unless disabled via feather_emulate.`,
      inputSchema: z.strictObject({
        html: z.string().max(2_000_000).describe("HTML markup to load into the tab."),
        tab_id: tabId,
        include_snapshot: z.boolean().default(true).describe("Append the start of the page outline to the result. Set false when only confirmation is needed."),
        timeout_ms: timeoutMs("loading the HTML", "45000")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ html, tab_id, include_snapshot, timeout_ms }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab(tab_id);
        await tab.setContent(html, timeout_ms);
        return report(tab, [`Loaded ${plural(Buffer.byteLength(html, "utf8"), "byte")} of HTML into tab ${tab.id}.`], { snapshot: include_snapshot });
      })
  );

  historyTool(
    "feather_go_back",
    "Go back one page",
    -1,
    "Return to the previous page in this tab's navigation history using standard browser history traversal. Fails when the tab has no earlier page."
  );
  historyTool(
    "feather_go_forward",
    "Go forward one page",
    1,
    "Undo feather_go_back: load the page that came after the current one in this tab's history. Fails when there is no later page."
  );

  server.registerTool(
    "feather_reload",
    {
      title: "Reload the page",
      description: "Load the current page again from the network, discarding anything typed into it. Use it when a page looks stale or half-loaded.",
      inputSchema: z.strictObject({ tab_id: tabId, include_snapshot: includeSnapshot, timeout_ms: timeoutMs("the page load", "45000") }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: true }
    },
    ({ tab_id, include_snapshot, timeout_ms }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab(tab_id);
        const before = tab.mark();
        await tab.reload(timeout_ms);
        return report(tab, ["Reloaded the page."], { before, snapshot: include_snapshot });
      })
  );

  // ---- Reading --------------------------------------------------------------

  server.registerTool(
    "feather_snapshot",
    {
      title: "Read the page",
      description: `Read the current page as a text outline. This does not change the page.

The outline is the page's visible text in reading order. Headings start with #, list items with -, table rows are | cell | cell |, and regions are announced as --- navigation ---. Every link, button and form field appears inline as [label](eN); fields show their kind and current value, e.g. [textbox: Email = "a@b.c"](e7). Give an eN ref to feather_click, feather_type or feather_select_option. A ref keeps pointing at the same element until that element leaves the page.

Long pages come in parts: the result says which offset continues. To find something on a long page, pass contains instead of paging through it. mode="controls" lists only the links, buttons and fields, one per line, with link addresses.

Examples:
  - "What does the page say about pricing?" -> contains="pric"
  - "Which links are in the footer?" -> selector="footer", mode="controls"
  - "Continue reading" -> offset=<the offset the previous result gave>`,
      inputSchema: z.strictObject({
        tab_id: tabId,
        mode: z
          .enum(["outline", "controls"])
          .default("outline")
          .describe("'outline': the page text with controls marked inline (default). 'controls': only links, buttons and fields, one per line, with link addresses."),
        selector: z.string().min(1).max(500).optional().describe('Limit the outline to the first element matching this CSS selector, e.g. "main" or "#results".'),
        contains: z.string().min(1).max(200).optional().describe("Return only the lines that contain this text (case-insensitive), each with its line number."),
        offset: z.number().int().min(0).default(0).describe("Line to start from. Use the offset a previous result gave to continue."),
        max_chars: z.number().int().min(500).max(CHARACTER_LIMIT).default(12_000).describe("Most characters of outline to return."),
        response_format: ResponseFormat
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: true }
    },
    ({ tab_id, mode, selector, contains, offset, max_chars, response_format }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab(tab_id);
        // A later part of the same outline must come from the same reading, or the offsets would not line up.
        const outline = await tab.outline(selector ?? "", offset > 0);
        const all = mode === "controls" ? outline.controls.map(controlLine) : wrapLong(outline.lines);
        const needle = contains?.toLowerCase();
        const numbered = all.map((line, index) => ({ line, index }));
        const matching = needle === undefined ? numbered : numbered.filter(entry => entry.line.toLowerCase().includes(needle));
        const rendered = matching.map(entry => (needle === undefined ? entry.line : `${entry.index}: ${entry.line}`));
        const { shown, next } = takeLines(rendered, offset, max_chars);

        if (response_format === "json") {
          const page: Record<string, unknown> = {
            tab: tab.id,
            title: outline.title,
            url: outline.url,
            scroll_y: outline.scrollY,
            page_height: outline.scrollHeight,
            viewport_height: outline.viewportHeight,
            mode,
            total: rendered.length,
            count: shown.length,
            offset,
            has_more: next !== undefined,
            ...(next === undefined ? {} : { next_offset: next }),
            truncated: outline.truncated,
            style_limited: outline.styleLimited,
            lines: shown
          };
          if (mode === "controls" && needle === undefined) page.controls = outline.controls.slice(offset, offset + shown.length);
          return json(page);
        }

        const lines = [...engine.takeNotices(), pageHeader(tab, outline, outline.controls.length)];
        if (outline.truncated) lines.push("Note: this page is very large; the outline stops early. Use selector to read one part of it.");
        if (outline.styleLimited) lines.push(STYLE_LIMITED_NOTE);
        if (rendered.length === 0) {
          lines.push(
            "",
            needle !== undefined
              ? `No line contains "${contains}". Try a shorter or different word.`
              : mode === "controls"
                ? "The page has no links, buttons or form fields."
                : "(The page has no readable text. If it should have, it may still be loading: try feather_wait_for.)"
          );
        } else if (shown.length === 0) {
          lines.push("", `offset=${offset} is past the end: there are ${plural(rendered.length, "line")}.`);
        } else {
          const what = needle !== undefined ? `matching line` : mode === "controls" ? "control" : "line";
          const numbering = needle !== undefined ? " Each starts with its line number: pass one as offset (without contains) to read on from there." : "";
          lines.push(`Showing ${what}s ${offset + 1}-${offset + shown.length} of ${rendered.length}.${next === undefined ? "" : ` More: call again with offset=${next}.`}${numbering}`, "", ...shown);
        }
        return text(...lines);
      })
  );

  server.registerTool(
    "feather_screenshot",
    {
      title: "Take a screenshot",
      description: `Capture the page as a PNG image, as Feather Browser renders it.

Returns the visible viewport by default; full_page=true captures from the top of the page down (up to ${MAX_FULL_PAGE_HEIGHT} px). Use it to check layout or anything visual. To read text or find things to click, feather_snapshot is faster and more exact.`,
      inputSchema: z.strictObject({
        tab_id: tabId,
        full_page: z.boolean().default(false).describe(`Capture the whole page height (up to ${MAX_FULL_PAGE_HEIGHT} px) instead of only the visible area.`),
        save_to: z
          .string()
          .min(1)
          .max(1000)
          .optional()
          .describe('Also save the PNG to this absolute path, e.g. "C:\\\\Users\\\\me\\\\shots\\\\home.png". The folder must exist and the file must not.')
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: true }
    },
    ({ tab_id, full_page, save_to }) =>
      engine.exclusive(async () => {
        if (save_to !== undefined) {
          if (!path.isAbsolute(save_to)) throw new ToolError(`save_to must be an absolute path; "${save_to}" is relative.`);
          if (path.extname(save_to).toLowerCase() !== ".png") throw new ToolError("save_to must end in .png: the screenshot is a PNG image.");
          const folder = path.dirname(save_to);
          if (!existsSync(folder) || !statSync(folder).isDirectory()) throw new ToolError(`The folder ${folder} does not exist. Create it first or choose another path.`);
          if (existsSync(save_to)) throw new ToolError(`${save_to} already exists and will not be overwritten. Choose another file name.`);
        }
        const tab = await engine.tab(tab_id);
        const shot = await tab.screenshot(full_page);
        const info = await tab.refresh();
        const lines = [
          ...engine.takeNotices(),
          `Screenshot of ${clip(info.url, 200)} (tab ${tab.id}): ${shot.width}x${shot.height} px PNG, ${megabytes(shot.png.length)}.`
        ];
        if (shot.cutFrom !== undefined) lines.push(`The page is ${shot.cutFrom} px tall; the capture stops at ${shot.height} px.`);
        if (save_to !== undefined) {
          try {
            writeFileSync(save_to, shot.png, { flag: "wx" });
          } catch (error) {
            throw new ToolError(`Could not save the screenshot to ${save_to}: ${error instanceof Error ? error.message : String(error)}`);
          }
          lines.push(`Saved to ${save_to}.`);
        }
        if (shot.png.length > MAX_INLINE_IMAGE_BYTES) {
          if (save_to === undefined) {
            throw new ToolError(
              `The screenshot is ${megabytes(shot.png.length)}, too large to return inline. Call again with save_to to write it to a file${full_page ? ", or without full_page for just the visible area" : ""}.`
            );
          }
          lines.push("The image is too large to show inline; open the saved file.");
          return text(...lines);
        }
        return { content: [{ type: "text", text: lines.join("\n") }, { type: "image", data: shot.png.toString("base64"), mimeType: "image/png" }] };
      })
  );

  server.registerTool(
    "feather_pdf",
    {
      title: "Save the page as a PDF",
      description: `Render the current page using @media print rules and save it as a PDF 1.4 document to save_to.

Supports portrait or landscape orientation, background colors/images, scale (0.1 to 2.0), custom paper dimensions and margins in inches (default US Letter 8.5x11 in with 0.4 in margins), and page ranges such as "1-2, 4". The destination folder must exist and the target file must not already exist.`,
      inputSchema: z.strictObject({
        save_to: z
          .string()
          .min(1)
          .max(1000)
          .describe('Absolute path ending in .pdf where the PDF should be saved, e.g. "/tmp/report.pdf" or "C:\\\\Users\\\\me\\\\report.pdf". The folder must exist and the file must not.'),
        landscape: z.boolean().optional().describe("Print in landscape orientation (default false)."),
        print_background: z.boolean().optional().describe("Include CSS background colors and images (default false)."),
        scale: z.number().min(0.1).max(2.0).optional().describe("Scale factor for rendering the page (0.1-2.0, default 1.0)."),
        paper_width: z.number().min(1).max(100).optional().describe("Paper width in inches (1-100, default 8.5)."),
        paper_height: z.number().min(1).max(100).optional().describe("Paper height in inches (1-100, default 11.0)."),
        margin_top: z.number().min(0).max(50).optional().describe("Top margin in inches (0-50, default 0.4)."),
        margin_bottom: z.number().min(0).max(50).optional().describe("Bottom margin in inches (0-50, default 0.4)."),
        margin_left: z.number().min(0).max(50).optional().describe("Left margin in inches (0-50, default 0.4)."),
        margin_right: z.number().min(0).max(50).optional().describe("Right margin in inches (0-50, default 0.4)."),
        page_ranges: z.string().min(1).max(200).optional().describe('Page ranges to print, e.g. "1-2, 4". Omit for all pages.'),
        tab_id: tabId
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: false }
    },
    ({
      save_to,
      landscape,
      print_background,
      scale,
      paper_width,
      paper_height,
      margin_top,
      margin_bottom,
      margin_left,
      margin_right,
      page_ranges,
      tab_id
    }) =>
      engine.exclusive(async () => {
        if (!path.isAbsolute(save_to)) throw new ToolError(`save_to must be an absolute path; "${save_to}" is relative.`);
        if (path.extname(save_to).toLowerCase() !== ".pdf") throw new ToolError("save_to must end in .pdf: the output is a PDF document.");
        const folder = path.dirname(save_to);
        if (!existsSync(folder) || !statSync(folder).isDirectory()) throw new ToolError(`The folder ${folder} does not exist. Create it first or choose another path.`);
        if (existsSync(save_to)) throw new ToolError(`${save_to} already exists and will not be overwritten. Choose another file name.`);

        const tab = await engine.tab(tab_id);
        const pdf = await tab.printToPdf({
          landscape,
          printBackground: print_background,
          scale,
          paperWidth: paper_width,
          paperHeight: paper_height,
          marginTop: margin_top,
          marginBottom: margin_bottom,
          marginLeft: margin_left,
          marginRight: margin_right,
          pageRanges: page_ranges
        });
        try {
          writeFileSync(save_to, pdf, { flag: "wx" });
        } catch (error) {
          throw new ToolError(`Could not save the PDF to ${save_to}: ${error instanceof Error ? error.message : String(error)}`);
        }
        const info = await tab.refresh();
        const size = pdf.length >= 1024 * 1024 ? megabytes(pdf.length) : `${(pdf.length / 1024).toFixed(1)} KB`;
        return text(...engine.takeNotices(), `Saved PDF of ${clip(info.url, 200)} (tab ${tab.id}) to ${save_to} (${size}).`);
      })
  );

  // ---- Acting ---------------------------------------------------------------

  server.registerTool(
    "feather_click",
    {
      title: "Click an element",
      description: `Click a link, button, checkbox or any other element on the page.

Point at the element with exactly one of: ref (from the page outline, most reliable), label (its visible text) or selector (CSS). The element is scrolled into view and clicked: with a real mouse press when Feather confirms the pointer is on it, otherwise with a click sent from script to exactly that element. The result says what was clicked and where the tab is afterwards; when the click led to another page, the new page's outline is included.

Examples:
  - "Follow the Pricing link" -> label="Pricing"
  - "Press the button marked [button: Search](e3)" -> ref="e3"
  - "Tick the terms checkbox" -> ref="e9" (click again to untick)
For drop-down lists use feather_select_option; to fill a text field use feather_type.`,
      inputSchema: z.strictObject({
        ...targetFields,
        double: z.boolean().default(false).describe("Double-click instead of a single click."),
        tab_id: tabId,
        include_snapshot: includeSnapshot
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ ref, selector, label, double, tab_id, include_snapshot }) =>
      engine.exclusive(async () => {
        const target = oneTarget({ ref, selector, label }, "click");
        const tab = await engine.tab(tab_id);
        const before = tab.mark();
        const done = await tab.click(target, double);
        const headline = [`${double ? "Double-clicked" : "Clicked"} ${done.desc} (${done.ref}).`];
        if (done.matches !== undefined && done.matches > 1) headline.push(`${done.matches} elements match that label; the first was used. Use a ref to pick another.`);
        if (done.fallback) headline.push(`The click was sent to the element from script rather than with the mouse, because ${done.fallback}.`);
        if (done.unopened) headline.push(`The page did not change. If this link should have opened another page, that page may have failed to load: open it directly with feather_navigate, url="${clip(done.unopened, 500)}".`);
        return report(tab, headline, { before, snapshot: include_snapshot });
      })
  );

  server.registerTool(
    "feather_type",
    {
      title: "Type into a field",
      description: `Put text into a text field, search box or text area, optionally pressing Enter afterwards.

Point at the field with exactly one of ref, label or selector. By default the field's existing content is replaced; pass clear=false to add to the end instead. submit=true presses Enter after typing, which submits most search boxes and single-field forms. The result confirms the field's new value (passwords are shown masked).

Examples:
  - "Search the site for rust" -> label="Search", text="rust", submit=true
  - "Fill in the email field" -> ref="e7", text="me@example.com"
  - "Empty the field" -> ref="e7", text=""`,
      inputSchema: z.strictObject({
        ...targetFields,
        text: z.string().max(20_000).describe("The text to put in the field. An empty string with clear=true empties the field."),
        clear: z.boolean().default(true).describe("Replace what the field holds (default). false appends to the existing content."),
        submit: z.boolean().default(false).describe("Press Enter after typing."),
        tab_id: tabId,
        include_snapshot: includeSnapshot
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ ref, selector, label, text: typed, clear, submit, tab_id, include_snapshot }) =>
      engine.exclusive(async () => {
        const target = oneTarget({ ref, selector, label }, "type into");
        const tab = await engine.tab(tab_id);
        const before = tab.mark();
        const done = await tab.type(target, typed, clear, submit);
        const headline = [`Typed into ${done.desc} (${done.ref})${submit ? " and pressed Enter" : ""}.`];
        if (done.matches !== undefined && done.matches > 1) headline.push(`${done.matches} elements match that label; the first was used. Use a ref to pick another.`);
        if (done.forced) headline.push("Keystrokes did not produce the text, so the field's value was set directly; a page that listens for individual key presses may not have noticed every character.");
        return report(tab, headline, { before, snapshot: include_snapshot });
      })
  );

  server.registerTool(
    "feather_select_option",
    {
      title: "Choose from a drop-down list",
      description: `Choose an option in a <select> drop-down list.

Point at the list with exactly one of ref, label or selector, and name the option by its visible text (or its value attribute), or give its position with index. The outline shows a list as [select: name = "current option"](eN); feather_snapshot with mode="controls" lists its options. If the option does not exist the error lists the ones that do.

Only for native <select> lists. Checkboxes, radio buttons and custom-built drop-downs are operated with feather_click.`,
      inputSchema: z.strictObject({
        ...targetFields,
        option: z.string().min(1).max(500).optional().describe('Visible text of the option to choose, e.g. "United Kingdom" (case-insensitive; its value attribute also works).'),
        index: z.number().int().min(0).optional().describe("Position of the option to choose, counting from 0. Use instead of option."),
        tab_id: tabId,
        include_snapshot: includeSnapshot
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: true }
    },
    ({ ref, selector, label, option, index, tab_id, include_snapshot }) =>
      engine.exclusive(async () => {
        const target = oneTarget({ ref, selector, label }, "choose from");
        if ((option === undefined) === (index === undefined)) throw new ToolError("Give either option (the option's text) or index (its position), one of the two.");
        const tab = await engine.tab(tab_id);
        const before = tab.mark();
        const desc = await tab.selectOption(target, option, index);
        return report(tab, [`Chose an option: ${desc}.`], { before, snapshot: include_snapshot });
      })
  );

  server.registerTool(
    "feather_press_key",
    {
      title: "Press a key",
      description: `Press a keyboard key in the page, in whichever element has focus (click or type into an element first to focus it).

Keys: a single character, or Enter, Tab, Escape, Backspace, Delete, Space, ArrowLeft, ArrowRight, ArrowUp, ArrowDown, Home, End, PageUp, PageDown, F1-F12. Add modifiers with +, e.g. "Shift+Tab" or "Control+A".

Use it to submit a form with Enter, dismiss a dialog with Escape, or move through a menu with the arrow keys. To enter text use feather_type. Keys do not scroll the page in Feather: use feather_scroll.`,
      inputSchema: z.strictObject({
        key: z.string().min(1).max(40).describe('The key to press, e.g. "Enter", "Escape", "ArrowDown", "a", "Control+A".'),
        tab_id: tabId,
        include_snapshot: includeSnapshot
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ key, tab_id, include_snapshot }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab(tab_id);
        const before = tab.mark();
        const pressed = await tab.key(key);
        await tab.settle();
        return report(tab, [`Pressed ${pressed}.`], { before, snapshot: include_snapshot });
      })
  );

  server.registerTool(
    "feather_scroll",
    {
      title: "Scroll the page",
      description: `Scroll the page, either by screens or to bring one element into view.

Reading with feather_snapshot never needs scrolling: the outline always covers the whole page. Scroll when a page loads more content as you go down, or before feather_screenshot to choose what the image shows.

Examples:
  - "Load more results" -> direction="bottom"
  - "Show the comments section in the next screenshot" -> selector="#comments"`,
      inputSchema: z.strictObject({
        direction: z.enum(["down", "up", "top", "bottom"]).optional().describe("Which way to scroll. Default down. Ignored when an element is given."),
        pages: z.number().min(0.1).max(50).default(1).describe("How many screens to move for up and down."),
        ...targetFields,
        tab_id: tabId
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: true }
    },
    ({ direction, pages, ref, selector, label, tab_id }) =>
      engine.exclusive(async () => {
        const target = optionalTarget({ ref, selector, label });
        const tab = await engine.tab(tab_id);
        const before = await tab.refresh();
        const scrolled = await tab.scroll(target ? { target } : { direction: direction ?? "down", pages });
        const after = scrolled.info;
        const moved = after.scrollY !== before.scrollY || after.scrollX !== before.scrollX;
        const headline = moved
          ? `Scrolled from ${before.scrollY} px to ${after.scrollY} px.`
          : target
            ? "The page did not need to move."
            : "The page did not move: it is already at that end, or it fits in one screen.";
        // Feather measures pages for script without their images, so on some pages it misjudges where things are drawn.
        const aim =
          scrolled.shown === undefined
            ? undefined
            : scrolled.shown
              ? `${scrolled.desc} is in view.`
              : `${scrolled.desc} could not be confirmed in view: Feather's measurements of this page do not match what it draws (usually because of images). Check with feather_screenshot, and scroll by direction if it is off.`;
        const grew = after.scrollHeight > before.scrollHeight ? `The page grew from ${before.scrollHeight} to ${after.scrollHeight} px: more content loaded.` : undefined;
        return text(...engine.takeNotices(), headline, aim, grew, pageHeader(tab, after));
      })
  );

  server.registerTool(
    "feather_wait_for",
    {
      title: "Wait for the page",
      description: `Wait until the page shows some text, stops showing it, or contains an element, then report whether that happened.

Pages that fill themselves in asynchronously after loading (search results, dashboards, anything showing "Loading...") can be waited on here instead of repeating feather_snapshot. With none of text, text_gone and selector, this simply waits for timeout_ms.

Examples:
  - "Wait for the results to appear" -> text="results for"
  - "Wait until the spinner is gone" -> text_gone="Loading"
  - "Give the page two seconds" -> timeout_ms=2000`,
      inputSchema: z.strictObject({
        text: z.string().min(1).max(500).optional().describe("Wait until the page contains this text (case-insensitive)."),
        text_gone: z.string().min(1).max(500).optional().describe("Wait until the page no longer contains this text (case-insensitive)."),
        selector: z.string().min(1).max(500).optional().describe('Wait until an element matching this CSS selector exists, e.g. ".result".'),
        timeout_ms: z.number().int().min(100).max(120_000).default(10_000).describe("Give up after this many milliseconds."),
        tab_id: tabId,
        include_snapshot: z.boolean().default(false).describe("Append the page outline to the result.")
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: true }
    },
    ({ text: wanted, text_gone, selector, timeout_ms, tab_id, include_snapshot }, ctx) =>
      engine.exclusive(async () => {
        const conditions = [wanted, text_gone, selector].filter(value => value !== undefined).length;
        if (conditions > 1) throw new ToolError("Give at most one of text, text_gone and selector per call.");
        const tab = await engine.tab(tab_id);
        const before = tab.mark();
        const started = Date.now();
        const met = await tab.waitFor({ text: wanted, textGone: text_gone, selector }, timeout_ms, ctx.mcpReq.signal);
        const took = Date.now() - started;
        const what = wanted !== undefined ? `the text "${wanted}"` : text_gone !== undefined ? `the text "${text_gone}" to go away` : selector !== undefined ? `an element matching ${selector}` : "";
        const headline =
          conditions === 0
            ? `Let the page run for ${took} ms.`
            : met
              ? `Found after ${took} ms: ${what}.`
              : `Timed out after ${took} ms without ${what}. The page may need longer, or the text may be worded differently (check with feather_snapshot).`;
        return report(tab, [headline], { before, snapshot: include_snapshot });
      })
  );

  server.registerTool(
    "feather_evaluate",
    {
      title: "Run JavaScript in the page",
      description: `Run JavaScript in the page and return the value of its last expression.

For anything the other tools do not cover: reading a value from the DOM, counting elements, calling a function the page defines. Objects and arrays come back as JSON, DOM elements as a description with a ref usable in feather_click. If the code returns a promise, the settled value is returned.

The code runs as a script, not a function body: end with an expression, do not use a bare top-level "return" or "await" (wrap in an async function and call it if you need await).

Examples:
  - "How many rows does the table have?" -> code="document.querySelectorAll('table tr').length"
  - "Get every link address" -> code="Array.from(document.links).map(a => a.href)"
  - "Read localStorage" -> code="JSON.stringify(localStorage)"`,
      inputSchema: z.strictObject({
        code: z.string().min(1).max(100_000).describe("JavaScript to run in the page. The value of the last expression is returned."),
        timeout_ms: z.number().int().min(100).max(120_000).default(10_000).describe("How long to wait for a returned promise to settle, in milliseconds."),
        tab_id: tabId
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ code, timeout_ms, tab_id }, ctx) =>
      engine.exclusive(async () => {
        const tab = await engine.tab(tab_id);
        const value = await tab.evaluate(code, timeout_ms, ctx.mcpReq.signal);
        let shown = formatValue(value);
        let note: string | undefined;
        if (shown.length > CHARACTER_LIMIT) {
          note = `The result is ${shown.length} characters; only the first ${CHARACTER_LIMIT} are shown. Narrow the code to return less, for example with slice() or by picking the fields you need.`;
          shown = shown.slice(0, CHARACTER_LIMIT);
        }
        return text(...engine.takeNotices(), note, shown === "" ? '(empty string "")' : shown);
      })
  );

  server.registerTool(
    "feather_hover",
    {
      title: "Hover over an element",
      description: `Move the pointer over an element without clicking it, revealing hover menus, tooltips or :hover styles.

Point at the element with exactly one of ref (from the page outline), label or selector. The element is scrolled into view, the engine pointer moves onto it, and mouseover/mouseenter/pointerover/pointerenter events are delivered. Pass include_snapshot=true to inspect menus or tooltips that appeared.`,
      inputSchema: z.strictObject({
        ...targetFields,
        tab_id: tabId,
        include_snapshot: includeSnapshot
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: true }
    },
    ({ ref, selector, label, tab_id, include_snapshot }) =>
      engine.exclusive(async () => {
        const target = oneTarget({ ref, selector, label }, "hover over");
        const tab = await engine.tab(tab_id);
        const before = tab.mark();
        const done = await tab.hover(target);
        const headline = [`Hovered over ${done.desc} (${done.ref}).`];
        if (done.matches !== undefined && done.matches > 1) headline.push(`${done.matches} elements match that label; the first was used. Use a ref to pick another.`);
        if (done.fallback) headline.push(`Hover events were sent from script because ${done.fallback}.`);
        return report(tab, headline, { before, snapshot: include_snapshot });
      })
  );

  server.registerTool(
    "feather_drag",
    {
      title: "Drag an element onto another",
      description: `Drag a source element and drop it onto a target element (supporting both pointer dragging and HTML5 drag-and-drop DataTransfer events).

Specify the source with exactly one of source_ref, source_selector or source_label, and the destination with exactly one of target_ref, target_selector or target_label. When both elements fit in the viewport, real pointer press/move/release events are dispatched alongside dragstart/dragenter/dragover/drop/dragend; otherwise synthetic drag and pointer events are delivered directly to both elements.`,
      inputSchema: z.strictObject({
        source_ref: targetFields.ref.describe('Element ref of the item to drag, e.g. "e4".'),
        source_selector: targetFields.selector.describe('CSS selector for the item to drag, e.g. "#card-1".'),
        source_label: targetFields.label.describe('Visible label of the item to drag.'),
        target_ref: targetFields.ref.describe('Element ref of the drop target, e.g. "e9".'),
        target_selector: targetFields.selector.describe('CSS selector for the drop target, e.g. "#dropzone".'),
        target_label: targetFields.label.describe('Visible label of the drop target.'),
        tab_id: tabId,
        include_snapshot: includeSnapshot
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ source_ref, source_selector, source_label, target_ref, target_selector, target_label, tab_id, include_snapshot }) =>
      engine.exclusive(async () => {
        const source = oneTarget({ ref: source_ref, selector: source_selector, label: source_label }, "drag from");
        const destination = oneTarget({ ref: target_ref, selector: target_selector, label: target_label }, "drop onto");
        const tab = await engine.tab(tab_id);
        const before = tab.mark();
        const done = await tab.drag(source, destination);
        const headline = [`Dragged ${done.sourceDesc} (${done.sourceRef}) onto ${done.targetDesc} (${done.targetRef}).`];
        if (done.fallback) headline.push(`Used synthetic drag events because ${done.fallback}.`);
        return report(tab, headline, { before, snapshot: include_snapshot });
      })
  );

  server.registerTool(
    "feather_fill_form",
    {
      title: "Fill multiple form fields",
      description: `Fill several form fields in one call: text inputs, textareas, <select> lists, checkboxes/radios and <input type="file"> inputs.

Each entry in fields identifies one control with exactly one of ref, selector or label, plus value:
- string for textboxes, textareas and <select> options
- boolean (true/false) for checkboxes, radios and switches
- absolute file path (or array of paths) for <input type="file">

Pass submit=true to press Enter after filling the fields. Much faster than calling feather_type / feather_click / feather_select_option one field at a time.`,
      inputSchema: z.strictObject({
        fields: z
          .array(
            z.strictObject({
              ...targetFields,
              value: z
                .union([z.string().max(20_000), z.boolean(), z.array(z.string().min(1).max(1000)).min(1).max(20)])
                .describe('Value to set: string for text or <select>, boolean for checkbox/radio/switch, or absolute file path(s) for <input type="file">.')
            })
          )
          .min(1)
          .max(50)
          .describe("Ordered list of form fields to fill."),
        submit: z.boolean().default(false).describe("Press Enter after filling all fields to submit the form."),
        tab_id: tabId,
        include_snapshot: includeSnapshot
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ fields, submit, tab_id, include_snapshot }) =>
      engine.exclusive(async () => {
        const parsed: FillField[] = fields.map((field, idx) => {
          const target = oneTarget(field, `fill in field #${idx + 1}`);
          return { ...target, value: field.value };
        });
        const tab = await engine.tab(tab_id);
        const before = tab.mark();
        const outcomes = await tab.fillForm(parsed, submit);
        const headline = [
          `Filled ${plural(outcomes.length, "field")}${submit ? " and pressed Enter" : ""}:`,
          ...outcomes.map(item => `- ${item.action} ${item.desc} (${item.ref})${item.detail ? ` [${item.detail}]` : ""}`)
        ];
        return report(tab, headline, { before, snapshot: include_snapshot });
      })
  );

  server.registerTool(
    "feather_upload_file",
    {
      title: "Attach files to a file input",
      description: `Attach one or more local files to an <input type="file"> element on the page.

Reads the local file(s), constructs real File objects and a FileList on the input (preserving filename, MIME type and content so FileReader, file.text(), and upload scripts can read them), updates the input value to C:\\fakepath\\<name>, and fires input and change events. Paths must be absolute (up to 8 MB per file, 16 MB total).`,
      inputSchema: z.strictObject({
        ...targetFields,
        paths: z
          .array(z.string().min(1).max(1000))
          .min(1)
          .max(20)
          .describe('Absolute local file path(s) to attach, e.g. ["C:\\\\Users\\\\me\\\\report.txt"].'),
        tab_id: tabId,
        include_snapshot: includeSnapshot
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ ref, selector, label, paths, tab_id, include_snapshot }) =>
      engine.exclusive(async () => {
        const target = oneTarget({ ref, selector, label }, "attach files to");
        const tab = await engine.tab(tab_id);
        const before = tab.mark();
        const done = await tab.uploadFile(target, paths);
        const sizeLabel = done.totalBytes >= 1024 ? `${(done.totalBytes / 1024).toFixed(1)} KB` : `${done.totalBytes} B`;
        const headline = [`Attached ${plural(done.count, "file")} (${done.names.join(", ")}, ${sizeLabel}) to ${done.desc} (${done.ref}).`];
        return report(tab, headline, { before, snapshot: include_snapshot });
      })
  );

  server.registerTool(
    "feather_resize",
    {
      title: "Resize the viewport",
      description: `Change the tab's viewport size in CSS pixels (and optionally its device scale factor) to test responsive/mobile layouts or adjust screenshot dimensions, or pass reset=true to restore the default 1280x840 viewport.

The custom viewport persists across feather_screenshot (including full_page=true) until you call feather_resize again or close the tab.`,
      inputSchema: z.strictObject({
        width: z.number().int().min(1).max(8192).optional().describe("Viewport width in CSS pixels (1-8192). Required unless reset=true."),
        height: z.number().int().min(1).max(8192).optional().describe("Viewport height in CSS pixels (1-8192). Required unless reset=true."),
        device_scale_factor: z.number().min(0.25).max(4).optional().describe("Device pixel ratio (0.25-4, default 1)."),
        reset: z.boolean().default(false).describe("Restore the default 1280x840 viewport."),
        tab_id: tabId
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ width, height, device_scale_factor, reset, tab_id }) =>
      engine.exclusive(async () => {
        if (reset && (width !== undefined || height !== undefined || device_scale_factor !== undefined)) {
          throw new ToolError("Give either reset=true or width/height, not both.");
        }
        if (!reset && (width === undefined || height === undefined)) {
          throw new ToolError("Give both width and height, or set reset=true.");
        }
        const tab = await engine.tab(tab_id);
        const res = await tab.resize({ width, height, deviceScaleFactor: device_scale_factor, reset });
        const info = await tab.refresh();
        const headline = res.reset
          ? `Reset viewport to ${res.width}x${res.height} px (scale ${res.deviceScaleFactor}).`
          : `Resized viewport to ${res.width}x${res.height} px (scale ${res.deviceScaleFactor}).`;
        return text(...engine.takeNotices(), headline, pageHeader(tab, info));
      })
  );

  server.registerTool(
    "feather_handle_dialog",
    {
      title: "Handle JavaScript dialogs",
      description: `Configure how alert(), confirm() and prompt() dialogs are answered in this tab, and inspect the history of dialogs that have already fired.

Feather handles JavaScript dialogs without blocking the tab: by default confirm() returns false and prompt() returns null. Call this tool BEFORE triggering a dialog with accept=true (and optional prompt_text) so confirm() returns true and prompt() returns prompt_text, or call it without accept to inspect dialogs the page raised.`,
      inputSchema: z.strictObject({
        accept: z.boolean().optional().describe("How upcoming confirm()/prompt() dialogs in this tab should be answered: true to accept, false to dismiss. Omit to only read recorded dialogs."),
        prompt_text: z.string().max(4000).optional().describe("Text to return from window.prompt() when accept=true."),
        clear: z.boolean().default(false).describe("Clear the recorded dialog history after reading it."),
        tab_id: tabId,
        response_format: ResponseFormat
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: false }
    },
    ({ accept, prompt_text, clear, tab_id, response_format }) =>
      engine.exclusive(async () => {
        if (prompt_text !== undefined && accept !== true) {
          throw new ToolError("prompt_text can only be used with accept=true.");
        }
        const tab = await engine.tab(tab_id);
        const dialogs = await tab.handleDialog({ accept, promptText: prompt_text, clear });
        if (response_format === "json") {
          return json({
            tab: tab.id,
            ...(accept !== undefined ? { policy: { accept, ...(prompt_text !== undefined ? { prompt_text } : {}) } } : {}),
            cleared: clear,
            total: dialogs.length,
            dialogs
          });
        }
        const lines = [...engine.takeNotices()];
        if (accept !== undefined) {
          lines.push(
            accept
              ? `Upcoming dialogs in tab ${tab.id} will be accepted${prompt_text !== undefined ? ` (prompt text: "${clip(prompt_text, 200)}")` : ""}.`
              : `Upcoming dialogs in tab ${tab.id} will be dismissed.`
          );
        }
        if (dialogs.length === 0) {
          lines.push(`No JavaScript dialogs have been recorded in tab ${tab.id}.`);
        } else {
          lines.push(`${plural(dialogs.length, "recorded dialog")} in tab ${tab.id}${clear ? " (cleared)" : ""}:`, ...dialogs.map(formatDialogLine));
        }
        return text(...lines);
      })
  );

  // ---- Debugging & inspection -----------------------------------------------

  server.registerTool(
    "feather_console_messages",
    {
      title: "Read console messages",
      description: `Read console.log, console.info, console.warn, console.error, console.debug messages and uncaught JavaScript errors captured via CDP for this tab.

Captures messages from page startup (inline and external scripts) as well as later interactions and feather_evaluate calls. Filter by level or substring, pass id to inspect one message in full detail, or pass clear=true to empty the buffer after reading.`,
      inputSchema: z.strictObject({
        id: z.number().int().min(1).optional().describe("Optional message id to retrieve full untruncated details (including stack trace) for a single message."),
        level: z.enum(["all", "log", "info", "warn", "warning", "error", "debug"]).default("all").describe('Filter by console level, or "all" (default). "warn" and "warning" are treated identically.'),
        contains: z.string().min(1).max(200).optional().describe("Only include messages containing this text (case-insensitive)."),
        clear: z.boolean().default(false).describe("Clear the tab's console log buffer after reading."),
        limit: z.number().int().min(1).max(500).default(100).describe("Maximum number of messages to return."),
        offset: z.number().int().min(0).default(0).describe("Number of matching messages to skip, for paging."),
        tab_id: tabId,
        response_format: ResponseFormat
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: false }
    },
    ({ id, level, contains, clear, limit, offset, tab_id, response_format }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab(tab_id);
        if (id !== undefined) {
          const entry = await tab.consoleMessage(id);
          if (!entry) {
            throw new ToolError(`No console message with id ${id} exists in tab ${tab.id}. Call feather_console_messages to see available ids.`);
          }
          if (response_format === "json") return json({ tab: tab.id, message: entry });
          return text(...engine.takeNotices(), ...formatConsoleDetail(entry));
        }
        const all = await tab.consoleMessages(clear);
        const needle = contains?.toLowerCase();
        const wantLevel = level === "warn" ? "warning" : level;
        const filtered = all.filter(entry => {
          const entryLevel = entry.level.toLowerCase() === "warn" ? "warning" : entry.level.toLowerCase();
          if (wantLevel !== "all" && entryLevel !== wantLevel) return false;
          if (needle !== undefined && !entry.text.toLowerCase().includes(needle)) return false;
          return true;
        });
        const shown = filtered.slice(offset, offset + limit);
        const next = offset + shown.length;
        const hasMore = filtered.length > next;
        if (response_format === "json") {
          return json({
            tab: tab.id,
            total: filtered.length,
            count: shown.length,
            offset,
            has_more: hasMore,
            ...(hasMore ? { next_offset: next } : {}),
            cleared: clear,
            messages: shown
          });
        }
        if (filtered.length === 0) {
          return text(
            ...engine.takeNotices(),
            all.length === 0
              ? `No console messages recorded in tab ${tab.id}.`
              : `No console messages in tab ${tab.id} match the filter (${plural(all.length, "total message")}).`
          );
        }
        if (shown.length === 0) {
          return text(...engine.takeNotices(), `offset=${offset} is past the end: there are ${plural(filtered.length, "matching message")}.`);
        }
        return text(
          ...engine.takeNotices(),
          `${plural(filtered.length, "console message")} in tab ${tab.id}; showing ${offset + 1}-${next}${clear ? " (buffer cleared)" : ""}.`,
          ...shown.map(formatConsoleLine),
          hasMore ? `More: call again with offset=${next}.` : undefined
        );
      })
  );

  server.registerTool(
    "feather_get_console_message",
    {
      title: "Inspect a console message",
      description: `Return the full untruncated details of a single console message or uncaught exception captured in this tab, including its id, severity level, timestamp, source location, message text, and stack trace when available.

Get message id values from feather_console_messages.`,
      inputSchema: z.strictObject({
        id: z.number().int().min(1).describe("Numeric console message id from feather_console_messages (e.g. 1)."),
        tab_id: tabId,
        response_format: ResponseFormat
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ id, tab_id, response_format }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab(tab_id);
        const entry = await tab.consoleMessage(id);
        if (!entry) {
          throw new ToolError(`No console message with id ${id} exists in tab ${tab.id}. Call feather_console_messages to see available ids.`);
        }
        if (response_format === "json") return json({ tab: tab.id, ...entry });
        return text(...engine.takeNotices(), ...formatConsoleDetail(entry));
      })
  );

  server.registerTool(
    "feather_network_requests",
    {
      title: "List network requests",
      description: `List HTTP/HTTPS document, API, script, stylesheet and subresource requests captured via CDP for this tab.

Each entry includes a numeric request id (#1, #2, ...) that you can pass to feather_get_network_request to inspect full request/response headers and the response body preview. Filter by url_contains, status_min/status_max or failed_only=true.`,
      inputSchema: z.strictObject({
        url_contains: z.string().min(1).max(300).optional().describe("Only include requests whose URL or final URL contains this text (case-insensitive)."),
        status_min: z.number().int().min(0).max(599).optional().describe("Minimum HTTP status code to include (e.g. 400)."),
        status_max: z.number().int().min(0).max(599).optional().describe("Maximum HTTP status code to include (e.g. 499)."),
        failed_only: z.boolean().default(false).describe("Only include failed, blocked or HTTP 4xx/5xx requests."),
        clear: z.boolean().default(false).describe("Clear the tab's recorded network log after reading."),
        limit: z.number().int().min(1).max(500).default(100).describe("Maximum number of requests to return."),
        offset: z.number().int().min(0).default(0).describe("Number of matching requests to skip, for paging."),
        tab_id: tabId,
        response_format: ResponseFormat
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: false }
    },
    ({ url_contains, status_min, status_max, failed_only, clear, limit, offset, tab_id, response_format }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab(tab_id);
        const all = await tab.networkRequests(clear);
        const needle = url_contains?.toLowerCase();
        const filtered = all.filter(entry => {
          if (needle !== undefined && !entry.url.toLowerCase().includes(needle) && !entry.finalUrl.toLowerCase().includes(needle)) return false;
          if (status_min !== undefined && entry.status < status_min) return false;
          if (status_max !== undefined && entry.status > status_max) return false;
          if (failed_only && entry.ok && !entry.blocked && !entry.error && entry.status > 0 && entry.status < 400) return false;
          return true;
        });
        const shown = filtered.slice(offset, offset + limit);
        const next = offset + shown.length;
        const hasMore = filtered.length > next;
        if (response_format === "json") {
          return json({
            tab: tab.id,
            total: filtered.length,
            count: shown.length,
            offset,
            has_more: hasMore,
            ...(hasMore ? { next_offset: next } : {}),
            cleared: clear,
            requests: shown
          });
        }
        if (filtered.length === 0) {
          return text(
            ...engine.takeNotices(),
            all.length === 0
              ? `No network requests recorded in tab ${tab.id}.`
              : `No network requests in tab ${tab.id} match the filter (${plural(all.length, "total request")}).`
          );
        }
        if (shown.length === 0) {
          return text(...engine.takeNotices(), `offset=${offset} is past the end: there are ${plural(filtered.length, "matching request")}.`);
        }
        return text(
          ...engine.takeNotices(),
          `${plural(filtered.length, "network request")} in tab ${tab.id}; showing ${offset + 1}-${next}${clear ? " (log cleared)" : ""}. Call feather_get_network_request with a request_id for headers and body.`,
          ...shown.map(formatNetworkLine),
          hasMore ? `More: call again with offset=${next}.` : undefined
        );
      })
  );

  server.registerTool(
    "feather_get_network_request",
    {
      title: "Inspect a network request",
      description: `Inspect the full details of a single network request captured in this tab: method, URL, final URL after redirects, HTTP status, timing, byte counts, request headers, response headers and text/JSON response body preview (when available via CDP).

Get request_id values from feather_network_requests.`,
      inputSchema: z.strictObject({
        request_id: z.number().int().min(1).describe("Numeric request id from feather_network_requests (e.g. 1)."),
        include_body: z.boolean().default(true).describe("Include the response body preview when available (text/JSON/HTML/CSS/JS/XML responses)."),
        max_body_chars: z.number().int().min(100).max(CHARACTER_LIMIT).default(8_000).describe("Maximum characters of the response body preview to return."),
        tab_id: tabId,
        response_format: ResponseFormat
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ request_id, include_body, max_body_chars, tab_id, response_format }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab(tab_id);
        const detail = await tab.networkRequest(request_id);
        if (!detail) {
          throw new ToolError(`No network request with id ${request_id} exists in tab ${tab.id}. Call feather_network_requests to see available ids.`);
        }
        const rawBody = include_body ? detail.bodyPreview : undefined;
        const bodyTruncated = rawBody !== undefined && rawBody.length > max_body_chars;
        const body = rawBody !== undefined ? rawBody.slice(0, max_body_chars) : undefined;
        if (response_format === "json") {
          return json({
            tab: tab.id,
            id: detail.id,
            method: detail.method,
            url: detail.url,
            final_url: detail.finalUrl,
            status: detail.status,
            status_text: detail.statusText,
            ok: detail.ok,
            blocked: detail.blocked,
            is_subresource: detail.isSubresource,
            ...(detail.contentType ? { content_type: detail.contentType } : {}),
            ...(detail.error ? { error: detail.error } : {}),
            request_bytes: detail.requestBytes,
            response_bytes: detail.responseBytes,
            duration_ms: detail.durationMs,
            timestamp_ms: detail.timestampMs,
            request_headers: detail.requestHeaders,
            response_headers: detail.responseHeaders,
            ...(body !== undefined ? { body_preview: body, body_truncated: bodyTruncated } : {})
          });
        }
        const lines = [
          ...engine.takeNotices(),
          `Request #${detail.id}: ${detail.method} ${detail.url}`,
          detail.finalUrl !== detail.url ? `Final URL: ${detail.finalUrl}` : undefined,
          `Status: ${detail.blocked ? "BLOCKED" : `${detail.status} ${detail.statusText}`.trim()} · ${detail.durationMs} ms · req ${detail.requestBytes} B / res ${detail.responseBytes} B${detail.contentType ? ` · ${detail.contentType}` : ""}`,
          detail.error ? `Error: ${detail.error}` : undefined,
          "",
          `Request headers (${detail.requestHeaders.length}):`,
          ...(detail.requestHeaders.length ? detail.requestHeaders.map(h => `  ${h.name}: ${clip(h.value, 300)}`) : ["  (none)"]),
          "",
          `Response headers (${detail.responseHeaders.length}):`,
          ...(detail.responseHeaders.length ? detail.responseHeaders.map(h => `  ${h.name}: ${clip(h.value, 300)}`) : ["  (none)"])
        ];
        if (include_body) {
          lines.push("");
          if (body === undefined) {
            lines.push("Response body preview: (unavailable — binary or empty response)");
          } else {
            lines.push(`Response body preview${bodyTruncated ? ` (first ${max_body_chars} of ${rawBody?.length} chars)` : ""}:`, body);
          }
        }
        return text(...lines);
      })
  );

  server.registerTool(
    "feather_set_headers",
    {
      title: "Set extra HTTP headers",
      description: `Set custom HTTP headers that Feather Browser attaches to subsequent outgoing HTTP/HTTPS requests for this tab (for example Authorization, X-API-Key or Accept-Language).

Replaces any previously set extra headers for this tab; pass headers={} to clear them. For security and protocol correctness, Cookie, Host and Content-Length headers are managed by Feather and ignored here.`,
      inputSchema: z.strictObject({
        headers: z
          .record(z.string().min(1).max(200), z.string().max(8000))
          .describe('Header name/value pairs to attach to outgoing requests in this tab, e.g. {"Authorization": "Bearer ..."}. Pass {} to clear.'),
        tab_id: tabId
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ headers, tab_id }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab(tab_id);
        await tab.setExtraHeaders(headers);
        const names = Object.keys(headers);
        if (names.length === 0) {
          return text(...engine.takeNotices(), `Cleared all extra HTTP headers for tab ${tab.id}.`);
        }
        return text(
          ...engine.takeNotices(),
          `Set ${plural(names.length, "extra HTTP header")} for tab ${tab.id}: ${names.join(", ")}.`
        );
      })
  );

  server.registerTool(
    "feather_mock_network",
    {
      title: "Mock or block network requests",
      description: `Intercept matching outgoing HTTP/HTTPS requests in this tab and fulfill them with synthetic responses, abort them, or let them continue with modified headers.

Each rule specifies a glob url_pattern (supporting * and ?, e.g. "*/api/user*" or "*analytics*") and an action ("fulfill", "abort", or "continue"). Rules are evaluated in order; the first match wins. Call with clear=true (or an empty rules array) to disable interception and restore live networking.`,
      inputSchema: z.strictObject({
        rules: z
          .array(
            z.strictObject({
              url_pattern: z.string().min(1).max(1000).describe('Glob URL pattern to intercept, e.g. "*/api/*" or "*://example.com/data.json".'),
              action: z.enum(["fulfill", "abort", "continue"]).describe('"fulfill" returns a mock response, "abort" fails the request, "continue" forwards it (optionally with extra headers).'),
              status: z.number().int().min(100).max(599).optional().describe('HTTP status code for action="fulfill" (default 200).'),
              headers: z.record(z.string().min(1).max(200), z.string().max(8000)).optional().describe('Response headers for "fulfill" (e.g. {"Content-Type": "application/json"}) or request headers for "continue".'),
              body: z.string().max(2_000_000).optional().describe('UTF-8 response body for action="fulfill".'),
              error_reason: z.string().min(1).max(100).optional().describe('Failure reason for action="abort" (default "Failed").')
            })
          )
          .max(64)
          .optional()
          .describe("Ordered list of interception rules. Omit when passing clear=true."),
        clear: z.boolean().default(false).describe("Disable request interception and clear all active rules for this tab."),
        tab_id: tabId
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ rules, clear, tab_id }) =>
      engine.exclusive(async () => {
        if (clear && rules !== undefined && rules.length > 0) {
          throw new ToolError("Give either clear=true or rules, not both.");
        }
        if (!clear && rules === undefined) {
          throw new ToolError("Provide rules to intercept or pass clear=true to disable mocking.");
        }
        const tab = await engine.tab(tab_id);
        if (clear || !rules || rules.length === 0) {
          await tab.mockNetwork([]);
          return text(...engine.takeNotices(), `Cleared all network mock rules and disabled interception for tab ${tab.id}.`);
        }
        const mapped: NetworkMockRule[] = rules.map(rule => ({
          urlPattern: rule.url_pattern,
          action: rule.action,
          status: rule.status,
          headers: rule.headers,
          body: rule.body,
          errorReason: rule.error_reason
        }));
        await tab.mockNetwork(mapped);
        return text(
          ...engine.takeNotices(),
          `Enabled ${plural(mapped.length, "network mock rule")} for tab ${tab.id}:`,
          ...mapped.map((r, i) => `${i + 1}. ${r.action} ${r.urlPattern}${r.action === "fulfill" ? ` (status ${r.status ?? 200})` : ""}`)
        );
      })
  );

  server.registerTool(
    "feather_emulate",
    {
      title: "Emulate media, network, CPU, locale, UA, timezone, or geolocation",
      description: `Configure browser environment emulation for this tab in a single call: CSS media type and user preferences (dark mode, reduced motion), User-Agent / Accept-Language / platform, IANA timezone, BCP 47 locale, GPS geolocation, JavaScript execution toggle, HTTP cache bypass, network throttling ("online", "offline", "slow-3g", "fast-3g", "4g"), and CPU throttling (1x to 20x slowdown).

Only the parameters you supply are changed; pass "" to reset string overrides (media, color_scheme, reduced_motion, user_agent, timezone, locale), clear_geolocation=true to clear geolocation, network_conditions="online" for normal network, or cpu_throttling_rate=1 for normal CPU.`,
      inputSchema: z.strictObject({
        media: z.enum(["screen", "print", ""]).optional().describe('Emulated CSS media type: "screen", "print", or "" to reset.'),
        color_scheme: z.enum(["light", "dark", ""]).optional().describe('Emulate prefers-color-scheme: "light", "dark", or "" to reset.'),
        reduced_motion: z.enum(["reduce", "no-preference", ""]).optional().describe('Emulate prefers-reduced-motion: "reduce", "no-preference", or "" to reset.'),
        user_agent: z.string().max(1000).optional().describe('Custom User-Agent string (or "" to reset to Feather default).'),
        accept_language: z.string().max(500).optional().describe('Custom Accept-Language header & navigator.language value, e.g. "fr-FR,fr;q=0.9".'),
        platform: z.string().max(200).optional().describe('Custom navigator.platform value, e.g. "Linux x86_64" or "MacIntel".'),
        timezone: z.string().max(100).optional().describe('IANA timezone ID, e.g. "America/New_York" or "UTC" (or "" to reset).'),
        locale: z.string().max(100).optional().describe('BCP 47 locale for Intl APIs, e.g. "de-DE" or "ja-JP" (or "" to reset).'),
        latitude: z.number().min(-90).max(90).optional().describe("Emulated GPS latitude (-90 to 90). Must be paired with longitude."),
        longitude: z.number().min(-180).max(180).optional().describe("Emulated GPS longitude (-180 to 180). Must be paired with latitude."),
        accuracy: z.number().min(0).max(1_000_000).optional().describe("Emulated GPS accuracy in meters (default 1)."),
        clear_geolocation: z.boolean().optional().describe("Set true to remove any active geolocation override."),
        javascript_disabled: z.boolean().optional().describe("Disable (true) or re-enable (false) JavaScript execution in this tab."),
        cache_disabled: z.boolean().optional().describe("Disable (true) or re-enable (false) the HTTP response cache for this tab."),
        network_conditions: z
          .enum(["online", "offline", "slow-3g", "fast-3g", "4g"])
          .optional()
          .describe('Emulated network profile: "online" (normal), "offline", "slow-3g", "fast-3g", or "4g".'),
        cpu_throttling_rate: z.number().min(1).max(20).optional().describe("CPU throttling slowdown factor: 1 = normal (disabled), 2-20 = Nx slowdown."),
        tab_id: tabId
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({
      media,
      color_scheme,
      reduced_motion,
      user_agent,
      accept_language,
      platform,
      timezone,
      locale,
      latitude,
      longitude,
      accuracy,
      clear_geolocation,
      javascript_disabled,
      cache_disabled,
      network_conditions,
      cpu_throttling_rate,
      tab_id
    }) =>
      engine.exclusive(async () => {
        if (clear_geolocation && (latitude !== undefined || longitude !== undefined || accuracy !== undefined)) {
          throw new ToolError("Give either clear_geolocation=true or latitude/longitude, not both.");
        }
        if ((latitude !== undefined) !== (longitude !== undefined)) {
          throw new ToolError("Give both latitude and longitude together.");
        }
        const tab = await engine.tab(tab_id);
        const applied = await tab.emulate({
          media,
          colorScheme: color_scheme,
          reducedMotion: reduced_motion,
          userAgent: user_agent,
          acceptLanguage: accept_language,
          platform,
          timezone,
          locale,
          latitude,
          longitude,
          accuracy,
          clearGeolocation: clear_geolocation,
          javascriptDisabled: javascript_disabled,
          cacheDisabled: cache_disabled,
          networkConditions: network_conditions,
          cpuThrottlingRate: cpu_throttling_rate
        });
        if (applied.length === 0) {
          throw new ToolError(
            "Give at least one emulation setting to apply (media, color_scheme, reduced_motion, user_agent, accept_language, platform, timezone, locale, latitude/longitude, clear_geolocation, javascript_disabled, cache_disabled, network_conditions, or cpu_throttling_rate)."
          );
        }
        return text(...engine.takeNotices(), `Updated emulation for tab ${tab.id}: ${applied.join(", ")}.`);
      })
  );

  // ---- Coordinate mouse, storage, styles, verify, tracing, profiling --------

  server.registerTool(
    "feather_mouse",
    {
      title: "Control mouse pointer by coordinates",
      description: `Send coordinate-based pointer actions directly to the page via CDP Input.dispatchMouseEvent: move, click, down, up, drag, or wheel.

Useful for canvas apps, custom drag sliders, context menus, or clicking exact viewport pixel coordinates (x, y) when DOM refs are not applicable.`,
      inputSchema: z.strictObject({
        action: z.enum(["move", "click", "down", "up", "drag", "wheel"]).describe('Mouse action: "move", "click", "down", "up", "drag", or "wheel".'),
        x: z.number().finite().optional().describe("Viewport X coordinate in CSS pixels (defaults to last pointer X)."),
        y: z.number().finite().optional().describe("Viewport Y coordinate in CSS pixels (defaults to last pointer Y)."),
        end_x: z.number().finite().optional().describe('Destination X coordinate for action="drag".'),
        end_y: z.number().finite().optional().describe('Destination Y coordinate for action="drag".'),
        delta_x: z.number().finite().optional().describe('Horizontal wheel delta in pixels for action="wheel".'),
        delta_y: z.number().finite().optional().describe('Vertical wheel delta in pixels for action="wheel".'),
        button: z.enum(["left", "right", "middle"]).optional().describe('Mouse button: "left" (default), "right", or "middle".'),
        click_count: z.number().int().min(1).max(3).optional().describe("Number of clicks for action='click' (default 1; 2 for double-click)."),
        modifiers: z
          .array(z.enum(["Alt", "Control", "ControlOrMeta", "Meta", "Shift"]))
          .optional()
          .describe("Modifier keys to hold during the pointer action."),
        tab_id: tabId,
        include_snapshot: includeSnapshot
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ action, x, y, end_x, end_y, delta_x, delta_y, button, click_count, modifiers, tab_id, include_snapshot }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab(tab_id);
        const before = tab.mark();
        const res = await tab.mouse({
          action,
          x,
          y,
          endX: end_x,
          endY: end_y,
          deltaX: delta_x,
          deltaY: delta_y,
          button,
          clickCount: click_count,
          modifiers: encodeModifiers(modifiers)
        });
        const desc =
          res.action === "drag"
            ? `Dragged pointer from (${res.x}, ${res.y}) to (${res.endX}, ${res.endY}).`
            : res.action === "wheel"
              ? `Scrolled mouse wheel by (${res.deltaX ?? 0}, ${res.deltaY ?? 0}) at (${res.x}, ${res.y}).`
              : `Mouse ${res.action} at (${res.x}, ${res.y})${res.button ? ` (${res.button} button)` : ""}.`;
        return report(tab, [desc], { before, snapshot: include_snapshot });
      })
  );

  server.registerTool(
    "feather_storage",
    {
      title: "Manage localStorage, sessionStorage, and storage state",
      description: `Read, write, delete, or clear web storage (localStorage or sessionStorage) for the active tab's origin, OR export/import full Playwright-compatible storageState JSON (cookies + current-origin localStorage).

Use storage="local" or "session" with action="list"|"get"|"set"|"delete"|"clear", or storage="state" with action="export"|"import" (optionally saving/loading a JSON file via path).`,
      inputSchema: z.strictObject({
        storage: z.enum(["local", "session", "state"]).describe('"local" for localStorage, "session" for sessionStorage, or "state" for Playwright storageState export/import.'),
        action: z
          .enum(["list", "get", "set", "delete", "clear", "export", "import"])
          .describe('Action: "list"|"get"|"set"|"delete"|"clear" for local/session storage, or "export"|"import" for storage="state".'),
        key: z.string().min(1).max(1000).optional().describe('Storage key for action="get"|"set"|"delete".'),
        value: z.string().max(500_000).optional().describe('Storage value for action="set".'),
        path: z.string().min(1).max(1000).optional().describe('Optional file path to save (action="export") or read (action="import") storageState JSON.'),
        state_json: z.string().max(2_000_000).optional().describe('Inline Playwright storageState JSON string for action="import" (alternative to path).'),
        tab_id: tabId,
        response_format: ResponseFormat
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: false }
    },
    ({ storage, action, key, value, path: filePath, state_json, tab_id, response_format }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab(tab_id);
        if (storage === "state") {
          if (action === "export") {
            const state = await engine.exportStorageState(tab);
            if (filePath !== undefined) {
              const resolved = path.resolve(filePath);
              const folder = path.dirname(resolved);
              if (!existsSync(folder) || !statSync(folder).isDirectory()) {
                throw new ToolError(`The folder ${folder} does not exist. Create it first or choose another path.`);
              }
              writeFileSync(resolved, JSON.stringify(state, null, 2), "utf8");
              if (response_format === "json") return json({ saved_to: resolved, ...state });
              return text(
                ...engine.takeNotices(),
                `Exported storage state (${plural(state.cookies.length, "cookie")}, ${plural(state.origins.length, "origin")}) to ${resolved}.`
              );
            }
            if (response_format === "json") return json({ ...state });
            return text(...engine.takeNotices(), JSON.stringify(state, null, 2));
          }
          if (action === "import") {
            let rawJson = state_json;
            if (rawJson === undefined && filePath !== undefined) {
              const resolved = path.resolve(filePath);
              if (!existsSync(resolved)) throw new ToolError(`Storage state file does not exist: ${resolved}`);
              rawJson = readFileSync(resolved, "utf8");
            }
            if (!rawJson) throw new ToolError('Provide either path or state_json when importing storage="state".');
            let parsed: StorageState;
            try {
              parsed = JSON.parse(rawJson) as StorageState;
            } catch (error) {
              throw new ToolError(`Invalid storageState JSON: ${error instanceof Error ? error.message : String(error)}`);
            }
            const res = await engine.importStorageState(parsed, tab);
            if (response_format === "json") return json({ ...res });
            return text(
              ...engine.takeNotices(),
              `Imported storage state: set ${plural(res.cookiesSet, "cookie")} and ${plural(res.keysSet, "localStorage key")} across ${plural(res.originsRestored, "matching origin")}.`
            );
          }
          throw new ToolError('storage="state" supports only action="export" or action="import".');
        }

        if (action === "list") {
          const items = await tab.storageList(storage);
          const keys = Object.keys(items);
          if (response_format === "json") return json({ storage, count: keys.length, items });
          if (keys.length === 0) return text(...engine.takeNotices(), `${storage}Storage is empty.`);
          return text(
            ...engine.takeNotices(),
            `${storage}Storage (${plural(keys.length, "entry", "entries")}):`,
            ...keys.map(k => `- ${k} = ${clip(items[k] ?? "", 300)}`)
          );
        }
        if (action === "get") {
          if (key === undefined) throw new ToolError('Provide key for action="get".');
          const found = await tab.storageGet(storage, key);
          if (response_format === "json") return json({ storage, key, found: found !== null, value: found });
          return text(...engine.takeNotices(), found === null ? `${storage}Storage has no key "${key}".` : found);
        }
        if (action === "set") {
          if (key === undefined || value === undefined) throw new ToolError('Provide both key and value for action="set".');
          await tab.storageSet(storage, key, value);
          return text(...engine.takeNotices(), `Set ${storage}Storage["${key}"].`);
        }
        if (action === "delete") {
          if (key === undefined) throw new ToolError('Provide key for action="delete".');
          const existed = await tab.storageDelete(storage, key);
          return text(...engine.takeNotices(), existed ? `Deleted ${storage}Storage["${key}"].` : `${storage}Storage had no key "${key}".`);
        }
        if (action === "clear") {
          await tab.storageClear(storage);
          return text(...engine.takeNotices(), `Cleared ${storage}Storage.`);
        }
        throw new ToolError(`Unsupported action "${action}" for storage="${storage}".`);
      })
  );

  server.registerTool(
    "feather_get_styles",
    {
      title: "Inspect computed CSS styles",
      description: `Read computed CSS styles (from window.getComputedStyle) and bounding box dimensions (x, y, width, height) for a target element identified by ref, selector, or label.

Pass properties (e.g. ["color", "display", "font-size"]) to inspect specific CSS properties, or omit it for a curated set of ~50 key layout, typography, and visual properties (set all=true for every computed property).`,
      inputSchema: z.strictObject({
        ...targetFields,
        properties: z.array(z.string().min(1).max(100)).max(200).optional().describe('Optional list of CSS property names to read (kebab-case or camelCase), e.g. ["color", "display"].'),
        all: z.boolean().default(false).describe("Return every non-empty computed CSS property when properties is omitted."),
        tab_id: tabId,
        response_format: ResponseFormat
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ ref, selector, label, properties, all, tab_id, response_format }) =>
      engine.exclusive(async () => {
        const target = oneTarget({ ref, selector, label }, "inspect styles for");
        const tab = await engine.tab(tab_id);
        const res = await tab.getStyles(target, properties, all);
        if (response_format === "json") return json({ tab: tab.id, ...res });
        return text(...engine.takeNotices(), ...formatStylesResult(res));
      })
  );

  server.registerTool(
    "feather_verify",
    {
      title: "Verify visibility, value, or generate locator",
      description: `Run deterministic page assertions or generate a stable unique CSS & Playwright locator for an element.

Supported checks:
- "element_visible": verify an element (by ref/selector/label or role+accessible_name) is visible.
- "text_visible": verify text is visibly rendered on the page.
- "list_visible": verify all items in items[] are visible (optionally scoped to ref/selector/label).
- "value": verify an input/checkbox/select element matches expected_value.
- "generate_locator": return a verified unique CSS selector and Playwright locator string for an element.`,
      inputSchema: z.strictObject({
        check: z
          .enum(["element_visible", "text_visible", "list_visible", "value", "generate_locator"])
          .describe('Assertion or helper to run: "element_visible", "text_visible", "list_visible", "value", or "generate_locator".'),
        ...targetFields,
        role: z.string().min(1).max(100).optional().describe('Optional ARIA/implicit role for check="element_visible", e.g. "button" or "heading".'),
        accessible_name: z.string().min(1).max(300).optional().describe('Optional accessible name for check="element_visible".'),
        text: z.string().min(1).max(1000).optional().describe('Text to verify for check="text_visible".'),
        items: z.array(z.string().min(1).max(500)).min(1).max(100).optional().describe('List of visible items to verify for check="list_visible".'),
        expected_value: z.string().max(20_000).optional().describe('Expected value string for check="value" (use "true"/"false" for checkboxes).'),
        tab_id: tabId,
        response_format: ResponseFormat
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ check, ref, selector, label, role, accessible_name, text: wantText, items, expected_value, tab_id, response_format }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab(tab_id);
        const optTarget = optionalTarget({ ref, selector, label });
        if (check === "generate_locator") {
          const target = oneTarget({ ref, selector, label }, "generate a locator for");
          const loc = await tab.generateLocator(target);
          if (response_format === "json") return json({ check, ...loc });
          return text(
            ...engine.takeNotices(),
            `PASS: Generated locator for ${loc.desc} (${loc.ref})`,
            `CSS selector: ${loc.cssSelector}`,
            `Playwright locator: ${loc.playwrightLocator}`
          );
        }
        let res;
        if (check === "element_visible") {
          res = await tab.verifyElement({ target: optTarget, role, accessibleName: accessible_name });
        } else if (check === "text_visible") {
          if (!wantText) throw new ToolError('Provide text for check="text_visible".');
          res = await tab.verifyText(wantText);
        } else if (check === "list_visible") {
          if (!items || items.length === 0) throw new ToolError('Provide items[] for check="list_visible".');
          res = await tab.verifyList(items, optTarget);
        } else {
          const target = oneTarget({ ref, selector, label }, "verify value for");
          if (expected_value === undefined) throw new ToolError('Provide expected_value for check="value".');
          res = await tab.verifyValue(target, expected_value);
        }
        if (response_format === "json") return json({ check, ...res });
        const lines = [
          ...engine.takeNotices(),
          `${res.passed ? "PASS" : "FAIL"}: ${res.detail}`
        ];
        if (res.cssSelector) lines.push(`CSS selector: ${res.cssSelector}`);
        return text(...lines);
      })
  );

  server.registerTool(
    "feather_trace_start",
    {
      title: "Start a Chrome DevTools performance trace",
      description: `Start recording a real Chrome DevTools performance trace via CDP Tracing.start (default categories: devtools.timeline, loading, blink.user_timing, v8.execute).

Optionally pass reload=true to immediately reload the page and capture the full page-load timeline. Call feather_trace_stop when done to collect events and metrics.`,
      inputSchema: z.strictObject({
        categories: z.string().min(1).max(2000).optional().describe("Comma-separated Chrome trace categories (defaults to devtools.timeline, loading, blink.user_timing, v8.execute)."),
        reload: z.boolean().default(false).describe("Reload the active page immediately after starting the trace to record page load performance."),
        tab_id: tabId
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: false }
    },
    ({ categories, reload, tab_id }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab(tab_id);
        const started = await tab.traceStart({ categories, reload });
        return text(
          ...engine.takeNotices(),
          `Started performance trace on tab ${tab.id}${started.reloaded ? " and reloaded the page" : ""}.`,
          `Categories: ${started.categories}`,
          "Call feather_trace_stop when ready to collect trace events and summary metrics."
        );
      })
  );

  server.registerTool(
    "feather_trace_stop",
    {
      title: "Stop the performance trace and summarize",
      description: `Stop the active Chrome DevTools performance trace via CDP Tracing.end, collect all emitted trace events, optionally save the raw Chrome trace JSON file to path (loadable in Chrome DevTools Performance panel), and return duration, event count, long tasks, and top event breakdown.`,
      inputSchema: z.strictObject({
        path: z.string().min(1).max(1000).optional().describe('Optional file path to save the raw Chrome trace JSON (e.g. "/tmp/trace.json"). The parent folder must exist.'),
        tab_id: tabId,
        response_format: ResponseFormat
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: false }
    },
    ({ path: savePath, tab_id, response_format }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab(tab_id);
        const summary = await tab.traceStop(savePath);
        if (response_format === "json") return json({ tab: tab.id, ...summary });
        return text(...engine.takeNotices(), ...formatTraceSummary(summary));
      })
  );

  server.registerTool(
    "feather_performance_insights",
    {
      title: "Analyze page performance & Web Vitals",
      description: `Analyze the active page's runtime performance metrics and actionable insights: Navigation Timing (DNS, TCP, TTFB, DOMInteractive, DCL, Load), Paint Timing (FP, FCP, LCP), Cumulative Layout Shift (CLS), resource timings (slowest resources & total transfer bytes), DOM node counts, V8 JS heap usage, and any recently captured trace summary.`,
      inputSchema: z.strictObject({
        tab_id: tabId,
        response_format: ResponseFormat
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ tab_id, response_format }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab(tab_id);
        const perf = await tab.performanceInsights();
        if (response_format === "json") return json({ tab: tab.id, ...perf });
        return text(...engine.takeNotices(), ...formatPerformanceInsights(perf));
      })
  );

  server.registerTool(
    "feather_heap_snapshot",
    {
      title: "Capture a V8 heap snapshot",
      description: `Capture a full V8 JavaScript heap snapshot for the active tab via CDP HeapProfiler.takeHeapSnapshot, save it as a .heapsnapshot file (loadable in Chrome DevTools Memory panel) at path or a temporary file, and report its file size, node/edge counts, and JS heap memory usage.`,
      inputSchema: z.strictObject({
        path: z.string().min(1).max(1000).optional().describe('Optional file path to write the .heapsnapshot file. Defaults to a unique file in the system temporary directory.'),
        tab_id: tabId,
        response_format: ResponseFormat
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: false }
    },
    ({ path: savePath, tab_id, response_format }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab(tab_id);
        const snap = await tab.heapSnapshot(savePath);
        if (response_format === "json") return json({ tab: tab.id, ...snap });
        return text(...engine.takeNotices(), ...formatHeapSnapshot(snap));
      })
  );

  // ---- Tabs -----------------------------------------------------------------

  server.registerTool(
    "feather_list_tabs",
    {
      title: "List open tabs",
      description: "List the tabs open in Feather with their ids, titles and addresses, and which one is active. Tools act on the active tab unless given a tab_id. Does not start Feather: when it is not running the list is empty.",
      inputSchema: z.strictObject({ response_format: ResponseFormat }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ response_format }) =>
      engine.exclusive(async () => {
        if (engine.isRunning) await engine.syncTabs();
        const tabs = engine.listTabs();
        if (response_format === "json") return json({ running: engine.isRunning, total: tabs.length, tabs });
        if (!engine.isRunning) return text("Feather is not running, so no tabs are open. feather_navigate starts it and opens a page.");
        if (tabs.length === 0) return text("No tabs are open. feather_navigate or feather_new_tab opens one.");
        return text(
          ...engine.takeNotices(),
          `${plural(tabs.length, "tab")} open:`,
          ...tabs.map(tab => `- ${tab.id}${tab.active ? " (active)" : ""}: ${tab.title ? clip(tab.title, 100) : "(no title)"} \u2014 ${clip(tab.url, 200)}`)
        );
      })
  );

  server.registerTool(
    "feather_new_tab",
    {
      title: "Open a new tab",
      description: "Open a new tab and make it the active one, optionally loading an address in it. The other tabs keep their pages; switch between them with feather_select_tab. Close tabs you no longer need with feather_close_tab to keep memory low.",
      inputSchema: z.strictObject({
        url: z.string().min(1).max(8000).optional().describe('Address to load in the new tab, e.g. "https://example.com". Leave out for a blank tab.'),
        include_snapshot: z.boolean().default(true).describe("Append the start of the page outline when an address is loaded."),
        timeout_ms: timeoutMs("the page load", "45000")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: true }
    },
    ({ url, include_snapshot, timeout_ms }) =>
      engine.exclusive(async () => {
        const address = url === undefined ? undefined : normalizeUrl(url);
        const tab = await engine.openTab();
        if (address === undefined) return text(...engine.takeNotices(), `Opened blank tab ${tab.id}; it is now the active tab.`);
        try {
          await tab.navigate(address, timeout_ms);
        } catch (error) {
          await engine.closeTab(tab.id).catch(() => undefined);
          throw error;
        }
        return report(tab, [`Opened ${clip(address, 300)} in new tab ${tab.id}; it is now the active tab.`], { snapshot: include_snapshot });
      })
  );

  server.registerTool(
    "feather_select_tab",
    {
      title: "Switch to a tab",
      description: "Make another tab the active one, so that tools called without tab_id act on it. Returns that tab's title and address. Get tab ids from feather_list_tabs.",
      inputSchema: z.strictObject({
        tab_id: z.string().regex(/^t\d+$/, 'Tab ids look like "t1"').describe('The tab to switch to, e.g. "t2".')
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ tab_id }) =>
      engine.exclusive(async () => {
        const tab = await engine.selectTab(tab_id);
        const info = await tab.refresh();
        return text(...engine.takeNotices(), `Tab ${tab.id} is now the active tab.`, pageHeader(tab, info));
      })
  );

  server.registerTool(
    "feather_close_tab",
    {
      title: "Close a tab",
      description: "Close a tab and free its memory. The page and anything typed into it are gone. Leave tab_id out to close the active tab; the most recently opened remaining tab becomes active.",
      inputSchema: z.strictObject({ tab_id: tabId }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: false }
    },
    ({ tab_id }) =>
      engine.exclusive(async () => {
        if (!engine.isRunning) return text("Feather is not running, so there is no tab to close.");
        await engine.syncTabs();
        const id = tab_id ?? engine.listTabs().find(tab => tab.active)?.id;
        if (id === undefined) return text("No tabs are open, so there is nothing to close.");
        await engine.closeTab(id);
        const left = engine.listTabs();
        const active = left.find(tab => tab.active);
        return text(...engine.takeNotices(), `Closed tab ${id}.`, active ? `Active tab is now ${active.id}: ${clip(active.url, 200)}. ${plural(left.length, "tab")} open.` : "No tabs remain; the next browsing call opens a new one.");
      })
  );

  // ---- Cookies --------------------------------------------------------------

  server.registerTool(
    "feather_get_cookies",
    {
      title: "List cookies",
      description: "List the cookies Feather holds, optionally only those whose domain contains some text. Shows name, domain, path and flags; cookie values are left out unless include_values is true, because they are often login secrets. Use it to check whether a site has set a session or consent cookie.",
      inputSchema: z.strictObject({
        domain: z.string().min(1).max(200).optional().describe('Only cookies whose domain contains this text, e.g. "github.com".'),
        include_values: z.boolean().default(false).describe("Include cookie values. They can be login secrets: only ask for them when the value itself is needed."),
        limit: z.number().int().min(1).max(200).default(50).describe("Maximum number of cookies to return."),
        offset: z.number().int().min(0).default(0).describe("Number of cookies to skip, for paging."),
        response_format: ResponseFormat
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ domain, include_values, limit, offset, response_format }) =>
      engine.exclusive(async () => {
        interface Cookie {
          name: string;
          value: string;
          domain: string;
          path: string;
          secure: boolean;
          httpOnly: boolean;
        }
        if (!engine.isRunning) {
          return response_format === "json" ? json({ total: 0, count: 0, offset, cookies: [], has_more: false }) : text("Feather is not running, so it holds no cookies.");
        }
        const allCookies = await engine.getCookies();
        const wanted = domain?.toLowerCase();
        const all = allCookies.filter(cookie => wanted === undefined || cookie.domain.toLowerCase().includes(wanted));
        const shown = all.slice(offset, offset + limit).map(cookie => ({
          name: cookie.name,
          domain: cookie.domain,
          path: cookie.path,
          secure: cookie.secure,
          http_only: cookie.httpOnly,
          ...(include_values ? { value: cookie.value } : {})
        }));
        const next = offset + shown.length;
        const hasMore = all.length > next;
        if (response_format === "json") {
          return json({ total: all.length, count: shown.length, offset, cookies: shown, has_more: hasMore, ...(hasMore ? { next_offset: next } : {}) });
        }
        if (all.length === 0) return text(domain === undefined ? "Feather holds no cookies." : `Feather holds no cookies for domains containing "${domain}".`);
        return text(
          `${plural(all.length, "cookie")}${domain === undefined ? "" : ` for domains containing "${domain}"`}; showing ${offset + 1}-${next}.`,
          ...shown.map(cookie => {
            const flags = [cookie.secure ? "secure" : "", cookie.http_only ? "http-only" : ""].filter(Boolean).join(", ");
            return `- ${cookie.name} \u2014 ${cookie.domain}${cookie.path}${flags ? ` (${flags})` : ""}${"value" in cookie ? ` = ${clip(String(cookie.value), 300)}` : ""}`;
          }),
          hasMore ? `More: call again with offset=${next}.` : undefined
        );
      })
  );

  server.registerTool(
    "feather_set_cookie",
    {
      title: "Set a cookie",
      description: `Set or update a single HTTP cookie in Feather's cookie jar using standard CDP Network.setCookie.

Provide name, value, and either url (e.g. "https://example.com") or domain (e.g. "example.com"). If both url and domain are omitted, the active tab's current http/https URL is used. Supports path, secure, http_only, same_site ("Strict", "Lax", or "None"), and expires (Unix timestamp in seconds).`,
      inputSchema: z.strictObject({
        name: z.string().min(1).max(200).describe("Cookie name."),
        value: z.string().max(8000).describe("Cookie value."),
        url: z.string().min(1).max(2000).optional().describe('URL associated with the cookie (determines default domain, path, and secure flag), e.g. "https://example.com/app".'),
        domain: z.string().min(1).max(255).optional().describe('Cookie domain, e.g. "example.com" or ".example.com".'),
        path: z.string().min(1).max(1000).optional().describe('Cookie path (default "/").'),
        secure: z.boolean().optional().describe("Restrict cookie to HTTPS requests."),
        http_only: z.boolean().optional().describe("Hide cookie from document.cookie in JavaScript."),
        same_site: z.enum(["Strict", "Lax", "None"]).optional().describe('SameSite policy: "Strict", "Lax", or "None".'),
        expires: z.number().finite().optional().describe("Expiration time as a Unix timestamp in seconds. Omit for a session cookie."),
        tab_id: tabId
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ name, value, url, domain, path: cookiePath, secure, http_only, same_site, expires, tab_id }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab(tab_id);
        let effectiveUrl = url;
        if (effectiveUrl === undefined && domain === undefined) {
          if (/^https?:\/\//i.test(tab.url)) {
            effectiveUrl = tab.url;
          } else {
            throw new ToolError("Give either url or domain when setting a cookie (or navigate to an http/https page first).");
          }
        }
        await tab.setCookie({
          name,
          value,
          url: effectiveUrl,
          domain,
          path: cookiePath,
          secure,
          httpOnly: http_only,
          sameSite: same_site,
          expires
        });
        const scope = domain ?? effectiveUrl ?? "";
        return text(...engine.takeNotices(), `Set cookie "${name}" for ${clip(scope, 200)}${cookiePath ? ` (path ${cookiePath})` : ""}.`);
      })
  );

  server.registerTool(
    "feather_delete_cookies",
    {
      title: "Delete specific cookies",
      description: `Delete cookies matching a given name (and optional url, domain, or path) from Feather's cookie jar.

Use this to remove individual session or preference cookies without clearing every site's cookies (use feather_clear_cookies to wipe all cookies).`,
      inputSchema: z.strictObject({
        name: z.string().min(1).max(200).describe("Name of the cookie to delete."),
        url: z.string().min(1).max(2000).optional().describe('If specified, match cookies that apply to this URL, e.g. "https://example.com/".'),
        domain: z.string().min(1).max(255).optional().describe('If specified, match cookies with this domain, e.g. "example.com".'),
        path: z.string().min(1).max(1000).optional().describe('If specified, match cookies with this path, e.g. "/".'),
        tab_id: tabId
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: true, openWorldHint: false }
    },
    ({ name, url, domain, path: cookiePath, tab_id }) =>
      engine.exclusive(async () => {
        if (!engine.isRunning) return text("Feather is not running, so there are no cookies to delete.");
        if (tab_id !== undefined) {
          const tab = await engine.tab(tab_id);
          await tab.deleteCookies({ name, url, domain, path: cookiePath });
        } else {
          await engine.deleteCookies({ name, url, domain, path: cookiePath });
        }
        const scope = [domain ? `domain=${domain}` : "", url ? `url=${clip(url, 150)}` : "", cookiePath ? `path=${cookiePath}` : ""].filter(Boolean).join(", ");
        return text(...engine.takeNotices(), `Deleted cookie "${name}"${scope ? ` (${scope})` : ""}.`);
      })
  );

  server.registerTool(
    "feather_clear_cookies",
    {
      title: "Delete all cookies",
      description: "Delete every cookie Feather holds, for all sites. This signs the browser out everywhere and resets consent banners; pages already open keep what they have loaded until reloaded. There is no undo.",
      inputSchema: z.strictObject({}),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: true, openWorldHint: false }
    },
    () =>
      engine.exclusive(async () => {
        if (!engine.isRunning) return text("Feather is not running, so there are no cookies to delete.");
        await engine.clearCookies();
        return text("Deleted all cookies. Reload open pages for them to notice.");
      })
  );

  // ---- The browser itself ---------------------------------------------------

  server.registerTool(
    "feather_status",
    {
      title: "Show Feather's status",
      description: "Report whether Feather is running and, if so, its version, process id, memory use, profile folder, open tabs and CDP endpoint (other tools such as Playwright can attach to that endpoint). Does not start Feather. Use it to diagnose problems or to check memory use.",
      inputSchema: z.strictObject({ response_format: ResponseFormat }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ response_format }) =>
      engine.exclusive(async () => {
        const status = await engine.status();
        if (response_format === "json") return json({ ...status });
        return text(...engine.takeNotices(), statusText(status));
      })
  );

  server.registerTool(
    "feather_stop",
    {
      title: "Shut Feather down",
      description: "Close every tab and shut the Feather browser down, freeing its memory. Pages, typed text and (with the default temporary profile) cookies are discarded. Feather starts again by itself on the next browsing call, so this is safe to call when a task is finished or the browser misbehaves.",
      inputSchema: z.strictObject({}),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: true, openWorldHint: false }
    },
    () =>
      engine.exclusive(async () => {
        const wasRunning = await engine.stop();
        engine.takeNotices();
        return text(wasRunning ? "Feather has been shut down. It starts again on the next browsing call." : "Feather was not running.");
      })
  );
}
