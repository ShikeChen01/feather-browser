/** The tools this server offers, and how their results are worded for a model. */
import { existsSync, statSync, writeFileSync } from "node:fs";
import path from "node:path";

import type { McpServer } from "@modelcontextprotocol/server";
import * as z from "zod/v4";

import { ACTION_OUTLINE_CHARS, CHARACTER_LIMIT, MAX_FULL_PAGE_HEIGHT, MAX_INLINE_IMAGE_BYTES } from "./config.js";
import type { Engine, EngineStatus } from "./engine.js";
import { type Control, type EncodedValue, type Outline, type PageInfo, type PageMark, type Tab, type Target, ToolError } from "./tab.js";

type Content = { type: "text"; text: string } | { type: "image"; data: string; mimeType: string };
interface ToolResult {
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

function text(...lines: Array<string | undefined | false>): ToolResult {
  return { content: [{ type: "text", text: lines.filter((line): line is string => typeof line === "string").join("\n") }] };
}

function json(data: Record<string, unknown>): ToolResult {
  return { content: [{ type: "text", text: JSON.stringify(data, null, 2) }], structuredContent: data };
}

function clip(value: string, max: number): string {
  return value.length > max ? `${value.slice(0, max - 1)}\u2026` : value;
}

function plural(count: number, noun: string, many = `${noun}s`): string {
  return `${count} ${count === 1 ? noun : many}`;
}

function megabytes(bytes: number): string {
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

function normalizeUrl(raw: string): string {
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

const STYLE_LIMITED_NOTE =
  "Note: Feather was too slow at computing this page's styles to tell hidden parts from visible ones, so the outline may include menus, dialogs and other text that is not actually shown.";

function scrollNote(info: PageInfo): string {
  const max = Math.max(0, info.scrollHeight - info.viewportHeight);
  if (max === 0) return "fits in one screen";
  if (info.scrollY <= 0) return `at the top of ${info.scrollHeight} px`;
  if (info.scrollY >= max) return `at the bottom of ${info.scrollHeight} px`;
  return `scrolled ${info.scrollY} of ${max} px`;
}

function pageHeader(tab: Tab, info: PageInfo, controls?: number): string {
  const facts = [`Tab ${tab.id}`, scrollNote(info)];
  if (controls !== undefined) facts.push(plural(controls, "control"));
  return [`Page: ${info.title ? clip(info.title, 200) : "(no title)"}`, `URL: ${clip(info.url, 300)}`, facts.join(" \u00b7 ")].join("\n");
}

/** Breaks very long lines at spaces so paging by line never has to cut one. */
function wrapLong(lines: string[], max = 3000): string[] {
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
function takeLines(lines: string[], offset: number, maxChars: number): { shown: string[]; next: number | undefined } {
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

function outlineExcerpt(outline: Outline, maxChars: number): string {
  const lines = wrapLong(outline.lines);
  if (lines.length === 0) return "(The page has no readable text.)";
  const { shown, next } = takeLines(lines, 0, maxChars);
  const more = next === undefined ? "" : `\n\u2026 ${plural(lines.length - next, "more line")}: call feather_snapshot with offset=${next}, or with contains="\u2026" to search the page.`;
  return shown.join("\n") + more;
}

function formatValue(value: EncodedValue): string {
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
      `Memory: ${megabytes(status.memory.totalBytes)} working set in ${plural(status.memory.processes, "process", "processes")} (browser ${megabytes(status.memory.browserBytes)}, tabs ${megabytes(status.memory.tabBytes)})`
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
  historyTool(
    "feather_go_back",
    "Go back one page",
    -1,
    "Return to the page this tab showed before the current one, by loading its address again. Form entries and scroll position on that page are not restored, and a page that was the result of a submitted form is requested afresh. Fails when the tab has no earlier page."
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
                : "(The page has no readable text. If it should have, it may still be loading: try feather_wait_for, or it may need features Feather's engine lacks.)"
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
      description: `Capture the page as a PNG image, as Feather's engine renders it.

Returns the visible 1024x768 area by default; full_page=true captures from the top of the page down (up to ${MAX_FULL_PAGE_HEIGHT} px). Use it to check layout or anything visual. To read text or find things to click, feather_snapshot is faster and more exact.`,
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

Pages that fill themselves in after loading (search results, dashboards, anything showing "Loading...") only make progress while a Feather tool is running, so when content is missing, wait for it here instead of repeating feather_snapshot. With none of text, text_gone and selector, this simply lets the page run for timeout_ms.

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
              : `Timed out after ${took} ms without ${what}. The page may need longer, the text may be worded differently (check with feather_snapshot), or it may rely on features Feather's engine lacks.`;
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
      description: "Open a new tab and make it the active one, optionally loading an address in it. The other tabs keep their pages; switch between them with feather_select_tab. Each tab is a separate sandboxed process of about 15 MB, so close tabs you no longer need with feather_close_tab.",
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
        const reply = await engine.browserCommand<{ cookies: Cookie[] }>("Network.getCookies");
        const wanted = domain?.toLowerCase();
        const all = reply.cookies.filter(cookie => wanted === undefined || cookie.domain.toLowerCase().includes(wanted));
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
        await engine.browserCommand("Network.clearBrowserCookies");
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
