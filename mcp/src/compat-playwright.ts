/**
 * Optional @playwright/mcp drop-in compatibility layer (`--compat playwright` /
 * `FEATHER_MCP_COMPAT=playwright` / `--compat both` / `--compat all`).
 *
 * Exposes all 57 `@playwright/mcp` `browser_*` tools (core + vision/mouse +
 * cookies/storage + routing/network + testing/verify + tracing + pdf) backed by
 * Feather Browser v1.5.0 (lightweight, low-RAM, Chromium/CDP-compatible) and
 * its compact `[label](eN)` page outline.
 */
import { randomBytes } from "node:crypto";
import { existsSync, readFileSync, statSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";

import type { McpServer } from "@modelcontextprotocol/server";
import * as z from "zod/v4";

import { ACTION_OUTLINE_CHARS, CHARACTER_LIMIT, MAX_FULL_PAGE_HEIGHT, MAX_INLINE_IMAGE_BYTES } from "./config.js";
import type { Engine, StorageState } from "./engine.js";
import { type FillField, type NetworkEntry, type PageMark, type Tab, type Target, ToolError } from "./tab.js";
import {
  clip,
  formatConsoleLine,
  formatDialogLine,
  formatNetworkDetail,
  formatNetworkLine,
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

export const PLAYWRIGHT_COMPAT_INSTRUCTIONS = `Browse and interact with web pages using Feather Browser in Playwright MCP compatibility mode (browser_* tool contract).

Pages are returned as Feather's compact structured text outline where interactive elements (including inside same-origin iframes) are marked inline as [label](eN). Pass that eN ref (or visible element label) to browser_click, browser_type, browser_hover, browser_drag, browser_select_option, browser_fill_form, or browser_evaluate.

Typical flow:
- browser_navigate opens a URL and returns the page outline with eN refs.
- browser_snapshot reads, pages through (offset), or searches (contains) the current page outline.
- browser_click, browser_type, browser_fill_form, browser_select_option, browser_hover, browser_drag, browser_file_upload, and browser_press_key act on the page and return the updated outline.
- browser_evaluate runs JavaScript (supports () => ... functions, (el) => ... with ref, and plain expressions).
- browser_tabs manages tabs by 0-based numeric index (list, new/create, select, close); browser_close stops the browser cleanly.

If content is still loading asynchronously, call browser_wait_for with text, textGone, or time (seconds).`;

const LINE_SEPARATORS = new RegExp("[" + String.fromCharCode(0x2028, 0x2029) + "]", "g");

function jsLiteral(value: unknown): string {
  return JSON.stringify(value).replace(LINE_SEPARATORS, ch => "\\u" + ch.charCodeAt(0).toString(16));
}

const CLICK_MODIFIER_BITS: Record<string, number> = {
  Alt: 1,
  Control: 2,
  Meta: 4,
  Shift: 8,
  ControlOrMeta: process.platform === "darwin" ? 4 : 2
};

function encodeClickModifiers(modifiers: readonly string[] | undefined): number {
  if (!modifiers || modifiers.length === 0) return 0;
  let mask = 0;
  for (const mod of modifiers) mask |= CLICK_MODIFIER_BITS[mod] ?? 0;
  return mask;
}

function compatTarget(ref: string | undefined, element: string | undefined, purpose: string): Target {
  const trimmedRef = ref?.trim();
  if (trimmedRef) return { ref: trimmedRef };
  const trimmedEl = element?.trim();
  if (trimmedEl) return { label: trimmedEl };
  throw new ToolError(`Specify which element to ${purpose} with ref (e.g. "e4") from browser_snapshot, or element label.`);
}

const STATIC_EXT_RE = /\.(?:png|jpe?g|gif|webp|svg|ico|bmp|avif|woff2?|ttf|otf|eot|css|m?js|map)$/i;

function isStaticRequest(entry: NetworkEntry): boolean {
  if (!entry.isSubresource) return false;
  const ct = (entry.contentType ?? "").toLowerCase().split(";")[0]?.trim() ?? "";
  if (
    ct.startsWith("image/") ||
    ct.startsWith("font/") ||
    ct.startsWith("audio/") ||
    ct.startsWith("video/") ||
    ct === "text/css" ||
    ct === "application/javascript" ||
    ct === "text/javascript" ||
    ct.startsWith("application/font")
  ) {
    return true;
  }
  try {
    const parsed = new URL(entry.url);
    if (STATIC_EXT_RE.test(parsed.pathname)) return true;
  } catch {
    if (STATIC_EXT_RE.test(entry.url.split(/[?#]/)[0] ?? "")) return true;
  }
  return false;
}

function buildEvaluateScript(fnSource: string, resolvedRef: string | undefined): string {
  const hasEl = resolvedRef !== undefined;
  const elExpr = hasEl ? `(window.__fmcp && window.__fmcp.byRef && window.__fmcp.byRef[${jsLiteral(resolvedRef)}])` : "undefined";
  return `(function(__src, __hasEl, __el){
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
    return __hasEl ? __val(__el) : __val();
  }
  return __val;
})(${jsLiteral(fnSource)}, ${hasEl ? "true" : "false"}, ${elExpr})`;
}

async function setSliderValue(tab: Tab, ref: string, value: string): Promise<string> {
  const code = `(function(__el, __val){
  if (!__el) throw new Error("Slider element not found.");
  var proto = window.HTMLInputElement && window.HTMLInputElement.prototype;
  var desc = proto && Object.getOwnPropertyDescriptor ? Object.getOwnPropertyDescriptor(proto, "value") : null;
  if (desc && desc.set) desc.set.call(__el, __val);
  else __el.value = __val;
  __el.dispatchEvent(new Event("input", { bubbles: true, cancelable: true }));
  __el.dispatchEvent(new Event("change", { bubbles: true, cancelable: true }));
  return String(__el.value);
})(window.__fmcp && window.__fmcp.byRef && window.__fmcp.byRef[${jsLiteral(ref)}], ${jsLiteral(value)})`;
  const res = await tab.evaluate(code, 5_000, new AbortController().signal);
  return formatValue(res);
}

function ensureParentFolder(filePath: string): void {
  const folder = path.dirname(filePath);
  if (!existsSync(folder) || !statSync(folder).isDirectory()) {
    throw new ToolError(`The folder ${folder} does not exist. Create it first or choose another path.`);
  }
}

function formatCompatTabs(tabs: Array<{ id: string; title: string; url: string; active: boolean }>): string[] {
  return tabs.map((tab, index) => `- ${index}: ${tab.active ? "(current) " : ""}[${tab.title ? clip(tab.title, 100) : "(no title)"}](${clip(tab.url, 200)})`);
}

export function registerPlaywrightCompatTools(server: McpServer, engine: Engine): void {
  async function report(tab: Tab, headline: string[], options: { before?: PageMark; snapshot?: boolean } = {}): Promise<ToolResult> {
    const opened = await engine.syncTabs();
    const before = options.before;
    const info = await tab.refresh();
    const lines = [...engine.takeNotices(), ...headline];
    let moved = false;
    if (before && info.url !== before.url) {
      moved = true;
      lines.push("The tab is now at a different address.");
    } else if (before && before.doc !== undefined && info.doc !== before.doc) {
      moved = true;
      lines.push("A new page loaded at the same address.");
    }
    for (const extra of opened) {
      lines.push(`A new tab opened: ${clip(extra.url, 200)}. Use browser_tabs with action="list" and action="select" to switch to it.`);
    }
    if (options.snapshot ?? moved) {
      const outline = await tab.outline();
      lines.push(pageHeader(tab, outline, outline.controls.length));
      if (outline.styleLimited) lines.push(STYLE_LIMITED_NOTE);
      lines.push("", outlineExcerpt(outline, ACTION_OUTLINE_CHARS, "browser_snapshot"));
    } else {
      lines.push(pageHeader(tab, info));
    }
    return text(...lines);
  }

  // 1. browser_navigate
  server.registerTool(
    "browser_navigate",
    {
      title: "Navigate to a URL",
      description:
        'Navigate the active browser tab to a URL and return the structured page outline with [label](eN) element refs. Starts Feather automatically on the first call.',
      inputSchema: z.object({
        url: z.string().min(1).max(8000).describe('The URL to navigate to, e.g. "https://example.com".')
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: true }
    },
    ({ url }) =>
      engine.exclusive(async () => {
        const address = normalizeUrl(url);
        const tab = await engine.tab();
        await tab.navigate(address);
        return report(tab, [`Navigated to ${clip(address, 300)}.`], { snapshot: true });
      })
  );

  // 2. browser_navigate_back
  server.registerTool(
    "browser_navigate_back",
    {
      title: "Go back to the previous page",
      description:
        "Go back to the previous page in the active tab's navigation history and return the updated page outline. Fails if there is no earlier page in history.",
      inputSchema: z.object({}),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: true }
    },
    () =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const before = tab.mark();
        await tab.travel(-1);
        return report(tab, ["Went back one page."], { before, snapshot: true });
      })
  );

  // 3. browser_snapshot
  server.registerTool(
    "browser_snapshot",
    {
      title: "Capture page snapshot",
      description:
        'Capture Feather\'s compact structured outline of the current page with inline [label](eN) refs for every interactive control. Supports paging via offset, filtering via contains, scoping via CSS selector, and optionally saving the snapshot to filename.',
      inputSchema: z.object({
        filename: z.string().min(1).max(1000).optional().describe("Save the captured snapshot text to this file path instead of only returning it inline."),
        offset: z.number().int().min(0).default(0).describe("Line index to start from when paging through a long snapshot."),
        contains: z.string().min(1).max(200).optional().describe("Return only lines containing this text (case-insensitive), prefixed with their line numbers."),
        selector: z.string().min(1).max(500).optional().describe('Limit the snapshot to the first element matching this CSS selector, e.g. "main".')
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: true }
    },
    ({ filename, offset, contains, selector }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const outline = await tab.outline(selector ?? "", offset > 0);
        const all = wrapLong(outline.lines);
        const needle = contains?.toLowerCase();
        const numbered = all.map((line, index) => ({ line, index }));
        const matching = needle === undefined ? numbered : numbered.filter(entry => entry.line.toLowerCase().includes(needle));
        const rendered = matching.map(entry => (needle === undefined ? entry.line : `${entry.index}: ${entry.line}`));
        const { shown, next } = takeLines(rendered, offset, 12_000);

        const header = pageHeader(tab, outline, outline.controls.length);
        const lines = [...engine.takeNotices(), header];
        if (outline.truncated) lines.push("Note: this page is very large; the outline stops early. Use selector to read one part of it.");
        if (outline.styleLimited) lines.push(STYLE_LIMITED_NOTE);

        if (filename !== undefined) {
          const targetPath = path.resolve(filename);
          ensureParentFolder(targetPath);
          const fileBody = [header, "", ...(rendered.length ? rendered : ["(The page has no readable text.)"])].join("\n");
          try {
            writeFileSync(targetPath, fileBody, "utf8");
          } catch (error) {
            throw new ToolError(`Could not save snapshot to ${targetPath}: ${error instanceof Error ? error.message : String(error)}`);
          }
          lines.push(`Saved snapshot to ${targetPath}.`);
        }

        if (rendered.length === 0) {
          lines.push("", needle !== undefined ? `No line contains "${contains}".` : "(The page has no readable text.)");
        } else if (shown.length === 0) {
          lines.push("", `offset=${offset} is past the end: there are ${plural(rendered.length, "line")}.`);
        } else {
          const what = needle !== undefined ? "matching line" : "line";
          lines.push(
            `Showing ${what}s ${offset + 1}-${offset + shown.length} of ${rendered.length}.${next === undefined ? "" : ` More: call browser_snapshot with offset=${next}.`}`,
            "",
            ...shown
          );
        }
        return text(...lines);
      })
  );

  // 4. browser_click
  server.registerTool(
    "browser_click",
    {
      title: "Click an element",
      description:
        'Perform a click (or double-click) on a web page element identified by its ref from browser_snapshot (e.g. "e4"), or by its visible element label if ref is omitted. Supports left/right/middle mouse buttons and keyboard modifiers.',
      inputSchema: z.object({
        element: z.string().min(1).max(300).optional().describe("Human-readable element description or visible label (used as fallback if ref is omitted)."),
        ref: z.string().min(1).max(64).optional().describe('Exact target element reference from browser_snapshot, e.g. "e4".'),
        doubleClick: z.boolean().default(false).describe("Whether to perform a double click instead of a single click."),
        button: z.enum(["left", "right", "middle"]).optional().describe('Mouse button to click: "left" (default), "right", or "middle".'),
        modifiers: z
          .array(z.enum(["Alt", "Control", "ControlOrMeta", "Meta", "Shift"]))
          .optional()
          .describe("Modifier keys to hold while clicking.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ element, ref, doubleClick, button, modifiers }) =>
      engine.exclusive(async () => {
        const target = compatTarget(ref, element, "click");
        const tab = await engine.tab();
        const before = tab.mark();
        const done = await tab.click(target, doubleClick, {
          button: button ?? "left",
          modifiers: encodeClickModifiers(modifiers)
        });
        const headline = [`${doubleClick ? "Double-clicked" : "Clicked"} ${done.desc} (${done.ref}).`];
        if (done.matches !== undefined && done.matches > 1) {
          headline.push(`${done.matches} elements match that label; the first was used. Use a ref to pick another.`);
        }
        if (done.fallback) headline.push(`The click was sent to the element from script rather than with the mouse, because ${done.fallback}.`);
        if (done.unopened) {
          headline.push(`The page did not change. If this link should have opened another page, open it directly with browser_navigate, url="${clip(done.unopened, 500)}".`);
        }
        return report(tab, headline, { before, snapshot: true });
      })
  );

  // 5. browser_hover
  server.registerTool(
    "browser_hover",
    {
      title: "Hover over an element",
      description:
        'Hover the mouse pointer over an element identified by its ref from browser_snapshot (or visible element label if ref is omitted) to reveal tooltips, hover menus, or :hover styles.',
      inputSchema: z.object({
        element: z.string().min(1).max(300).optional().describe("Human-readable element description or visible label (fallback if ref is omitted)."),
        ref: z.string().min(1).max(64).optional().describe('Exact target element reference from browser_snapshot, e.g. "e4".')
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: true }
    },
    ({ element, ref }) =>
      engine.exclusive(async () => {
        const target = compatTarget(ref, element, "hover over");
        const tab = await engine.tab();
        const before = tab.mark();
        const done = await tab.hover(target);
        const headline = [`Hovered over ${done.desc} (${done.ref}).`];
        if (done.fallback) headline.push(`Hover events were sent from script because ${done.fallback}.`);
        return report(tab, headline, { before, snapshot: true });
      })
  );

  // 6. browser_drag
  server.registerTool(
    "browser_drag",
    {
      title: "Drag and drop between two elements",
      description:
        "Perform drag and drop between a source element (startRef or startElement) and a destination element (endRef or endElement), dispatching both pointer and HTML5 drag-and-drop DataTransfer events.",
      inputSchema: z.object({
        startElement: z.string().min(1).max(300).optional().describe("Human-readable source element description or label (fallback if startRef is omitted)."),
        startRef: z.string().min(1).max(64).optional().describe('Exact source element reference from browser_snapshot, e.g. "e4".'),
        endElement: z.string().min(1).max(300).optional().describe("Human-readable target element description or label (fallback if endRef is omitted)."),
        endRef: z.string().min(1).max(64).optional().describe('Exact target element reference from browser_snapshot, e.g. "e9".')
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ startElement, startRef, endElement, endRef }) =>
      engine.exclusive(async () => {
        const source = compatTarget(startRef, startElement, "drag from");
        const destination = compatTarget(endRef, endElement, "drop onto");
        const tab = await engine.tab();
        const before = tab.mark();
        const done = await tab.drag(source, destination);
        const headline = [`Dragged ${done.sourceDesc} (${done.sourceRef}) onto ${done.targetDesc} (${done.targetRef}).`];
        if (done.fallback) headline.push(`Used synthetic drag events because ${done.fallback}.`);
        return report(tab, headline, { before, snapshot: true });
      })
  );

  // 7. browser_type
  server.registerTool(
    "browser_type",
    {
      title: "Type text into an editable element",
      description:
        "Type text into a textbox, search input, or textarea identified by ref (or element label if ref is omitted). Replaces existing text by default (set slowly=true to append without clearing first) and optionally presses Enter to submit.",
      inputSchema: z.object({
        element: z.string().min(1).max(300).optional().describe("Human-readable element description or visible label (fallback if ref is omitted)."),
        ref: z.string().min(1).max(64).optional().describe('Exact target element reference from browser_snapshot, e.g. "e7".'),
        text: z.string().max(20_000).describe("Text to type into the element."),
        submit: z.boolean().default(false).describe("Whether to submit the entered text by pressing Enter afterwards."),
        slowly: z.boolean().default(false).describe("Whether to append without clearing existing text first (mirrors Playwright sequential typing).")
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ element, ref, text: typed, submit, slowly }) =>
      engine.exclusive(async () => {
        const target = compatTarget(ref, element, "type into");
        const tab = await engine.tab();
        const before = tab.mark();
        const done = await tab.type(target, typed, !slowly, submit);
        const headline = [`Typed into ${done.desc} (${done.ref})${submit ? " and pressed Enter" : ""}.`];
        if (done.forced) {
          headline.push("Keystrokes did not produce the text, so the field's value was set directly.");
        }
        return report(tab, headline, { before, snapshot: true });
      })
  );

  // 8. browser_select_option
  server.registerTool(
    "browser_select_option",
    {
      title: "Select an option in a dropdown",
      description:
        'Select one or more options in a native <select> dropdown identified by ref (or element label if ref is omitted), matching each value against option visible text or value attributes.',
      inputSchema: z.object({
        element: z.string().min(1).max(300).optional().describe("Human-readable element description or visible label (fallback if ref is omitted)."),
        ref: z.string().min(1).max(64).optional().describe('Exact target element reference from browser_snapshot, e.g. "e6".'),
        values: z.array(z.string().min(1).max(500)).min(1).describe("Array of option values or visible labels to select in the dropdown.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: true }
    },
    ({ element, ref, values }) =>
      engine.exclusive(async () => {
        const target = compatTarget(ref, element, "select an option in");
        const tab = await engine.tab();
        const before = tab.mark();
        const desc = await tab.selectOption(target, values[0], undefined);
        const headline = [`Selected option: ${desc}.`];
        if (values.length > 1) {
          headline.push(`Note: selected the first value ("${values[0]}"); Feather single-select dropdowns take one active option.`);
        }
        return report(tab, headline, { before, snapshot: true });
      })
  );

  // 9. browser_fill_form
  server.registerTool(
    "browser_fill_form",
    {
      title: "Fill multiple form fields",
      description:
        "Fill multiple form fields in a single call. Each field specifies its ref (or name as fallback label), type (textbox, checkbox, radio, combobox, or slider), and value.",
      inputSchema: z.object({
        fields: z
          .array(
            z.object({
              name: z.string().min(1).max(300).optional().describe("Human-readable field name (also used as label fallback if ref is omitted)."),
              type: z
                .enum(["textbox", "checkbox", "radio", "combobox", "slider"])
                .optional()
                .describe("Type of the field: textbox, checkbox, radio, combobox, or slider."),
              ref: z.string().min(1).max(64).optional().describe('Exact target field reference from browser_snapshot, e.g. "e5".'),
              value: z
                .union([z.string().max(20_000), z.boolean(), z.number()])
                .describe('Value to fill in: string for textbox/combobox/slider, "true"/"false" or boolean for checkbox/radio.')
            })
          )
          .min(1)
          .max(50)
          .describe("Fields to fill in.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ fields }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const before = tab.mark();
        const summaryLines: string[] = [];

        const hasSlider = fields.some(field => field.type === "slider");
        if (!hasSlider) {
          const parsed: FillField[] = fields.map((field, idx) => {
            const target = compatTarget(field.ref, field.name, `fill in field #${idx + 1}`);
            const normalizedVal = typeof field.value === "number" ? String(field.value) : field.value;
            return { ...target, value: normalizedVal };
          });
          const outcomes = await tab.fillForm(parsed, false);
          for (const item of outcomes) {
            summaryLines.push(`- ${item.action} ${item.desc} (${item.ref})${item.detail ? ` [${item.detail}]` : ""}`);
          }
        } else {
          for (let idx = 0; idx < fields.length; idx++) {
            const field = fields[idx]!;
            const target = compatTarget(field.ref, field.name, `fill in field #${idx + 1}`);
            if (field.type === "slider") {
              const info = await tab.call<{ ref: string; desc: string; disabled: boolean }>("describeControl", target);
              if (info.disabled) throw new ToolError(`${info.desc} is disabled.`);
              const updated = await setSliderValue(tab, info.ref, String(field.value));
              summaryLines.push(`- set ${info.desc} (${info.ref}) = "${updated}"`);
            } else {
              const normalizedVal = typeof field.value === "number" ? String(field.value) : field.value;
              const outcomes = await tab.fillForm([{ ...target, value: normalizedVal }], false);
              for (const item of outcomes) {
                summaryLines.push(`- ${item.action} ${item.desc} (${item.ref})${item.detail ? ` [${item.detail}]` : ""}`);
              }
            }
          }
          await tab.settle();
        }

        const headline = [`Filled ${plural(fields.length, "field")}:`, ...summaryLines];
        return report(tab, headline, { before, snapshot: true });
      })
  );

  // 10. browser_file_upload
  server.registerTool(
    "browser_file_upload",
    {
      title: "Upload one or multiple files",
      description:
        'Attach one or more local files to an <input type="file"> element on the page. If ref and selector are omitted, automatically targets the first <input type="file"> element on the page.',
      inputSchema: z.object({
        paths: z
          .array(z.string().min(1).max(1000))
          .max(20)
          .optional()
          .describe("Absolute paths to the files to upload. Omit or pass an empty array to cancel."),
        ref: z.string().min(1).max(64).optional().describe('Optional ref of a specific <input type="file"> element from browser_snapshot.'),
        selector: z.string().min(1).max(500).optional().describe('Optional CSS selector for the <input type="file"> element. Defaults to input[type="file"].'),
        element: z.string().min(1).max(300).optional().describe("Optional visible label of the file input.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ paths, ref, selector, element }) =>
      engine.exclusive(async () => {
        if (!paths || paths.length === 0) {
          return text(...engine.takeNotices(), "File upload cancelled (no file paths provided).");
        }
        const target: Target = ref?.trim()
          ? { ref: ref.trim() }
          : selector?.trim()
            ? { selector: selector.trim() }
            : element?.trim()
              ? { label: element.trim() }
              : { selector: 'input[type="file"]' };
        const tab = await engine.tab();
        const before = tab.mark();
        const done = await tab.uploadFile(target, paths);
        const sizeLabel = done.totalBytes >= 1024 ? `${(done.totalBytes / 1024).toFixed(1)} KB` : `${done.totalBytes} B`;
        const headline = [`Uploaded ${plural(done.count, "file")} (${done.names.join(", ")}, ${sizeLabel}) to ${done.desc} (${done.ref}).`];
        return report(tab, headline, { before, snapshot: true });
      })
  );

  // 11. browser_press_key
  server.registerTool(
    "browser_press_key",
    {
      title: "Press a key on the keyboard",
      description:
        'Press a keyboard key or shortcut (e.g. "Enter", "Escape", "Tab", "ArrowDown", "Backspace", "a", or "Control+A") in the currently focused element and return the updated page outline.',
      inputSchema: z.object({
        key: z.string().min(1).max(40).describe('Name of the key to press or a character to generate, such as "ArrowLeft", "Enter", "a", or "Control+A".')
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ key }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const before = tab.mark();
        const pressed = await tab.key(key);
        await tab.settle();
        return report(tab, [`Pressed ${pressed}.`], { before, snapshot: true });
      })
  );

  // 12. browser_resize
  server.registerTool(
    "browser_resize",
    {
      title: "Resize the browser viewport",
      description:
        "Resize the active tab's viewport to the specified width and height in CSS pixels for responsive layout testing and screenshots.",
      inputSchema: z.object({
        width: z.number().int().min(1).max(8192).describe("Width of the browser viewport in CSS pixels."),
        height: z.number().int().min(1).max(8192).describe("Height of the browser viewport in CSS pixels.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ width, height }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const res = await tab.resize({ width, height });
        const info = await tab.refresh();
        return text(...engine.takeNotices(), `Resized viewport to ${res.width}x${res.height} px.`, pageHeader(tab, info));
      })
  );

  // 13. browser_handle_dialog
  server.registerTool(
    "browser_handle_dialog",
    {
      title: "Handle a JavaScript dialog",
      description:
        "Configure whether upcoming alert(), confirm(), and prompt() dialogs are accepted or dismissed (with optional promptText when accept=true), and report recorded dialogs.",
      inputSchema: z.object({
        accept: z.boolean().describe("Whether to accept (true) or dismiss (false) dialogs."),
        promptText: z.string().max(4000).optional().describe("The text to enter in response to a window.prompt() dialog when accept is true.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: false }
    },
    ({ accept, promptText }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const dialogs = await tab.handleDialog({
          accept,
          promptText: accept ? promptText : undefined,
          clear: false
        });
        const lines = [
          ...engine.takeNotices(),
          accept
            ? `Dialogs will be accepted${promptText !== undefined ? ` (prompt text: "${clip(promptText, 200)}")` : ""}.`
            : "Dialogs will be dismissed."
        ];
        if (dialogs.length > 0) {
          lines.push(`${plural(dialogs.length, "recorded dialog")}:`, ...dialogs.map(formatDialogLine));
        }
        return text(...lines);
      })
  );

  // 14. browser_console_messages
  server.registerTool(
    "browser_console_messages",
    {
      title: "Get console messages",
      description:
        'Return console messages (log, info, warning, error, debug) and uncaught JS exceptions captured in the active tab. Filter with onlyErrors=true or level ("error", "warning", "info", "debug").',
      inputSchema: z.object({
        onlyErrors: z.boolean().optional().describe("Only return error messages (equivalent to level='error')."),
        level: z
          .enum(["error", "warning", "warn", "info", "debug", "log", "all"])
          .optional()
          .describe('Severity level filter: "error", "warning" (errors + warnings), "info" (errors + warnings + info/log), or "debug"/"all" (everything).')
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ onlyErrors, level }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const all = await tab.consoleMessages(false);
        const effLevel = onlyErrors ? "error" : (level ?? "all");
        const filtered = all.filter(entry => {
          const lv = entry.level.toLowerCase() === "warn" ? "warning" : entry.level.toLowerCase();
          switch (effLevel) {
            case "error":
              return lv === "error";
            case "warning":
            case "warn":
              return lv === "error" || lv === "warning";
            case "info":
              return lv === "error" || lv === "warning" || lv === "info" || lv === "log";
            case "log":
              return lv === "log";
            case "debug":
            case "all":
            default:
              return true;
          }
        });
        if (filtered.length === 0) {
          return text(
            ...engine.takeNotices(),
            all.length === 0
              ? "No console messages recorded."
              : `No console messages match the filter (${plural(all.length, "total message")}).`
          );
        }
        return text(...engine.takeNotices(), `${plural(filtered.length, "console message")}:`, ...filtered.map(formatConsoleLine));
      })
  );

  // 15. browser_network_requests
  server.registerTool(
    "browser_network_requests",
    {
      title: "List network requests",
      description:
        "Return HTTP/HTTPS network requests made by the active tab. By default excludes static assets (images, fonts, CSS, JS); pass includeStatic=true to include every request.",
      inputSchema: z.object({
        includeStatic: z.boolean().default(false).describe("Whether to include static resources like images, fonts, stylesheets, and scripts (default false).")
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ includeStatic }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const all = await tab.networkRequests(false);
        const filtered = includeStatic ? all : all.filter(entry => !isStaticRequest(entry));
        if (filtered.length === 0) {
          return text(
            ...engine.takeNotices(),
            all.length === 0
              ? "No network requests recorded."
              : `No non-static network requests recorded (${plural(all.length, "static request")} hidden; pass includeStatic=true to show all).`
          );
        }
        return text(...engine.takeNotices(), `${plural(filtered.length, "network request")}:`, ...filtered.map(formatNetworkLine));
      })
  );

  // 16. browser_take_screenshot
  server.registerTool(
    "browser_take_screenshot",
    {
      title: "Take a screenshot",
      description: `Take a screenshot of the current page (viewport or fullPage up to ${MAX_FULL_PAGE_HEIGHT} px). Optionally scroll a target ref/element into view first and/or save the image to filename.`,
      inputSchema: z.object({
        type: z.enum(["png", "jpeg"]).default("png").describe('Image format ("png" default; Feather captures PNG images).'),
        filename: z.string().min(1).max(1000).optional().describe("File path to save the screenshot to. If omitted, returns the image inline."),
        fullPage: z.boolean().default(false).describe(`When true, captures the full scrollable page height (up to ${MAX_FULL_PAGE_HEIGHT} px) instead of only the viewport.`),
        element: z.string().min(1).max(300).optional().describe("Human-readable element description or label to scroll into view before capturing."),
        ref: z.string().min(1).max(64).optional().describe("Element ref from browser_snapshot to scroll into view before capturing.")
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: true }
    },
    ({ type, filename, fullPage, element, ref }) =>
      engine.exclusive(async () => {
        let targetPath: string | undefined;
        if (filename !== undefined) {
          targetPath = path.resolve(filename);
          ensureParentFolder(targetPath);
        }
        const tab = await engine.tab();
        if (ref?.trim() || element?.trim()) {
          const target = compatTarget(ref, element, "screenshot");
          await tab.scroll({ target });
        }
        const shot = await tab.screenshot(fullPage);
        const info = await tab.refresh();
        const lines = [
          ...engine.takeNotices(),
          `Screenshot of ${clip(info.url, 200)}: ${shot.width}x${shot.height} px PNG, ${megabytes(shot.png.length)}.`
        ];
        if (type === "jpeg") lines.push("Note: Feather captures screenshots in PNG format.");
        if (shot.cutFrom !== undefined) lines.push(`The page is ${shot.cutFrom} px tall; the capture stops at ${shot.height} px.`);
        if (targetPath !== undefined) {
          try {
            writeFileSync(targetPath, shot.png);
          } catch (error) {
            throw new ToolError(`Could not save screenshot to ${targetPath}: ${error instanceof Error ? error.message : String(error)}`);
          }
          lines.push(`Saved to ${targetPath}.`);
        }
        if (shot.png.length > MAX_INLINE_IMAGE_BYTES) {
          if (targetPath === undefined) {
            throw new ToolError(
              `The screenshot is ${megabytes(shot.png.length)}, too large to return inline. Call again with filename to write it to disk.`
            );
          }
          lines.push("The image is too large to show inline; open the saved file.");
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

  // 17. browser_pdf_save
  server.registerTool(
    "browser_pdf_save",
    {
      title: "Save page as PDF",
      description:
        "Save the current page as a PDF 1.4 document. Writes to filename if provided, or generates a unique .pdf path in the system temporary directory and returns the saved path.",
      inputSchema: z.object({
        filename: z.string().min(1).max(1000).optional().describe("File path to save the PDF to. Defaults to a temporary .pdf file if omitted.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: false }
    },
    ({ filename }) =>
      engine.exclusive(async () => {
        const targetPath =
          filename !== undefined
            ? path.resolve(filename)
            : path.join(os.tmpdir(), `feather-page-${Date.now()}-${randomBytes(3).toString("hex")}.pdf`);
        ensureParentFolder(targetPath);
        const tab = await engine.tab();
        const pdf = await tab.printToPdf({});
        try {
          writeFileSync(targetPath, pdf);
        } catch (error) {
          throw new ToolError(`Could not save PDF to ${targetPath}: ${error instanceof Error ? error.message : String(error)}`);
        }
        const info = await tab.refresh();
        const size = pdf.length >= 1024 * 1024 ? megabytes(pdf.length) : `${(pdf.length / 1024).toFixed(1)} KB`;
        return text(...engine.takeNotices(), `Saved PDF of ${clip(info.url, 200)} to ${targetPath} (${size}).`);
      })
  );

  // 18. browser_evaluate
  server.registerTool(
    "browser_evaluate",
    {
      title: "Evaluate JavaScript expression on page or element",
      description:
        'Evaluate a JavaScript function or expression in the active page. Supports arrow/function expressions such as "() => document.title", element callbacks such as "(el) => el.textContent" when ref or element is provided, async functions returning Promises, and plain expressions.',
      inputSchema: z.object({
        function: z
          .string()
          .min(1)
          .max(100_000)
          .describe('JavaScript function (e.g. "() => document.title" or "(el) => el.innerText") or expression to evaluate.'),
        element: z.string().min(1).max(300).optional().describe("Human-readable element description or label (fallback if ref is omitted when evaluating on an element)."),
        ref: z.string().min(1).max(64).optional().describe("Optional element ref from browser_snapshot to pass as the first argument to the function.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ function: fnSource, element, ref }, ctx) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        let resolvedRef: string | undefined;
        if (ref?.trim() || element?.trim()) {
          const target = compatTarget(ref, element, "evaluate on");
          const ctrl = await tab.call<{ ref: string }>("describeControl", target);
          resolvedRef = ctrl.ref;
        }
        const script = buildEvaluateScript(fnSource, resolvedRef);
        const value = await tab.evaluate(script, 10_000, ctx.mcpReq.signal);
        let shown = formatValue(value);
        let note: string | undefined;
        if (shown.length > CHARACTER_LIMIT) {
          note = `The result is ${shown.length} characters; only the first ${CHARACTER_LIMIT} are shown.`;
          shown = shown.slice(0, CHARACTER_LIMIT);
        }
        return text(...engine.takeNotices(), note, shown === "" ? '(empty string "")' : shown);
      })
  );

  // 19. browser_wait_for
  server.registerTool(
    "browser_wait_for",
    {
      title: "Wait for text or time",
      description:
        "Wait for specific text to appear on the page (text), disappear from the page (textGone), or wait for a specified duration in seconds (time). Returns the updated page outline.",
      inputSchema: z.object({
        time: z.number().min(0).max(120).optional().describe("The time to wait in seconds (also acts as timeout when paired with text or textGone)."),
        text: z.string().min(1).max(500).optional().describe("The text to wait for to appear on the page (case-insensitive)."),
        textGone: z.string().min(1).max(500).optional().describe("The text to wait for to disappear from the page (case-insensitive).")
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: true }
    },
    ({ time, text: wanted, textGone }, ctx) =>
      engine.exclusive(async () => {
        if (wanted !== undefined && textGone !== undefined) {
          throw new ToolError("Give at most one of text and textGone per call.");
        }
        if (time === undefined && wanted === undefined && textGone === undefined) {
          throw new ToolError("Specify at least one of time (seconds), text, or textGone.");
        }
        const tab = await engine.tab();
        const before = tab.mark();
        const hasCondition = wanted !== undefined || textGone !== undefined;
        const timeoutMs = time !== undefined ? Math.max(100, Math.round(time * 1000)) : 10_000;
        const started = Date.now();
        const met = await tab.waitFor({ text: wanted, textGone }, timeoutMs, ctx.mcpReq.signal);
        const took = Date.now() - started;
        const what = wanted !== undefined ? `the text "${wanted}"` : textGone !== undefined ? `the text "${textGone}" to disappear` : "";
        const headline = !hasCondition
          ? `Waited for ${took} ms.`
          : met
            ? `Found after ${took} ms: ${what}.`
            : `Timed out after ${took} ms waiting for ${what}.`;
        return report(tab, [headline], { before, snapshot: true });
      })
  );

  // 20. browser_tabs
  server.registerTool(
    "browser_tabs",
    {
      title: "Manage browser tabs",
      description:
        'List, create, close, or select a browser tab using 0-based numeric tab indices. Supported actions: "list", "new" (or "create"), "close", and "select".',
      inputSchema: z.object({
        action: z.enum(["list", "new", "create", "close", "select"]).describe('Operation to perform: "list", "new" / "create", "close", or "select".'),
        index: z.number().int().min(0).optional().describe("0-based tab index for select or close. If omitted for close, closes the current tab.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: false }
    },
    ({ action, index }) =>
      engine.exclusive(async () => {
        if (action === "list") {
          if (engine.isRunning) await engine.syncTabs();
          const tabs = engine.listTabs();
          if (!engine.isRunning || tabs.length === 0) return text("No open tabs.");
          return text(...engine.takeNotices(), `Open tabs (${tabs.length}):`, ...formatCompatTabs(tabs));
        }

        if (action === "new" || action === "create") {
          await engine.openTab();
          const tabs = engine.listTabs();
          return text(...engine.takeNotices(), `Opened a new tab (index ${tabs.length - 1}).`, ...formatCompatTabs(tabs));
        }

        if (action === "select") {
          if (index === undefined) throw new ToolError('Provide a 0-based index when calling browser_tabs with action="select".');
          if (!engine.isRunning) throw new ToolError("No tabs are open. Call browser_navigate or browser_tabs with action='new' first.");
          await engine.syncTabs();
          const tabs = engine.listTabs();
          const chosen = tabs[index];
          if (!chosen) {
            throw new ToolError(
              tabs.length === 0
                ? "No tabs are open."
                : `Tab index ${index} is out of range. Open tabs: ${tabs.length} (valid indices 0-${tabs.length - 1}).`
            );
          }
          const tab = await engine.selectTab(chosen.id);
          const updated = engine.listTabs();
          return report(tab, [`Selected tab ${index}.`, ...formatCompatTabs(updated)], { snapshot: true });
        }

        // action === "close"
        if (!engine.isRunning) return text("No tabs are open.");
        await engine.syncTabs();
        const tabs = engine.listTabs();
        if (tabs.length === 0) return text("No tabs are open.");
        let targetTab: { id: string } | undefined;
        let closedIndex: number;
        if (index !== undefined) {
          targetTab = tabs[index];
          closedIndex = index;
          if (!targetTab) {
            throw new ToolError(`Tab index ${index} is out of range. Open tabs: ${tabs.length} (valid indices 0-${tabs.length - 1}).`);
          }
        } else {
          closedIndex = tabs.findIndex(t => t.active);
          targetTab = closedIndex >= 0 ? tabs[closedIndex] : tabs.at(-1);
          if (closedIndex < 0) closedIndex = tabs.length - 1;
        }
        if (!targetTab) return text("No tabs are open.");
        await engine.closeTab(targetTab.id);
        const remaining = engine.listTabs();
        return text(
          ...engine.takeNotices(),
          `Closed tab ${closedIndex}.`,
          remaining.length > 0 ? `Remaining tabs (${remaining.length}):` : "No tabs remain.",
          ...formatCompatTabs(remaining)
        );
      })
  );

  // 21. browser_close
  server.registerTool(
    "browser_close",
    {
      title: "Close the browser",
      description:
        "Close all open pages and stop the Feather browser cleanly, freeing its memory and temporary profile. The browser restarts automatically on the next navigation call.",
      inputSchema: z.object({}),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: true, openWorldHint: false }
    },
    () =>
      engine.exclusive(async () => {
        const wasRunning = await engine.stop();
        engine.takeNotices();
        return text(wasRunning ? "Closed the browser." : "Browser was not running.");
      })
  );

  // 22. browser_network_request
  server.registerTool(
    "browser_network_request",
    {
      title: "Inspect a network request",
      description:
        "Return full details for a single recorded network request by numeric id (from browser_network_requests): URL, status, timing, request/response headers, and response body preview.",
      inputSchema: z.object({
        requestId: z.number().int().min(1).describe("Numeric request id from browser_network_requests (e.g. 1)."),
        includeBody: z.boolean().default(true).describe("Include response body preview when available.")
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ requestId, includeBody }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const detail = await tab.networkRequest(requestId);
        if (!detail) {
          throw new ToolError(`No network request with id ${requestId}. Call browser_network_requests to see recorded ids.`);
        }
        return text(...engine.takeNotices(), ...formatNetworkDetail(detail, includeBody, 8_000));
      })
  );

  // 23. browser_emulate_media
  server.registerTool(
    "browser_emulate_media",
    {
      title: "Emulate CSS media features",
      description:
        'Emulate CSS media type ("screen", "print", or "" to reset), colorScheme ("light", "dark", or ""), and reducedMotion ("reduce", "no-preference", or "") on the active page.',
      inputSchema: z.object({
        media: z.enum(["screen", "print", ""]).optional().describe('CSS media type ("screen", "print", or "" to reset).'),
        colorScheme: z.enum(["light", "dark", ""]).optional().describe('Emulate prefers-color-scheme ("light", "dark", or "" to reset).'),
        reducedMotion: z.enum(["reduce", "no-preference", ""]).optional().describe('Emulate prefers-reduced-motion ("reduce", "no-preference", or "" to reset).')
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ media, colorScheme, reducedMotion }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const applied = await tab.emulate({ media, colorScheme, reducedMotion });
        if (applied.length === 0) {
          throw new ToolError("Specify at least one of media, colorScheme, or reducedMotion.");
        }
        return text(...engine.takeNotices(), `Emulated media: ${applied.join(", ")}.`);
      })
  );

  // 24. browser_route
  server.registerTool(
    "browser_route",
    {
      title: "Mock or intercept network requests",
      description:
        'Register a network interception route matching pattern (glob with * and ?). Supply status/body/headers/contentType to fulfill, abort=true to fail the request, or omit both to continue (optionally with extra headers).',
      inputSchema: z.object({
        pattern: z.string().min(1).max(1000).describe('Glob URL pattern to intercept, e.g. "*/api/*" or "*analytics*".'),
        status: z.number().int().min(100).max(599).optional().describe("HTTP status code to return when fulfilling (default 200 when body/contentType is set)."),
        body: z.string().max(2_000_000).optional().describe("UTF-8 response body to return when fulfilling the route."),
        contentType: z.string().min(1).max(200).optional().describe('Shortcut for the Content-Type response header, e.g. "application/json".'),
        headers: z.record(z.string().min(1).max(200), z.string().max(8000)).optional().describe("Response headers (for fulfill) or request headers (for continue)."),
        abort: z.boolean().default(false).describe("Abort matching requests instead of fulfilling or continuing them.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ pattern, status, body, contentType, headers, abort }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const mergedHeaders = { ...(headers ?? {}), ...(contentType ? { "Content-Type": contentType } : {}) };
        const action: "fulfill" | "abort" | "continue" = abort
          ? "abort"
          : status !== undefined || body !== undefined || contentType !== undefined
            ? "fulfill"
            : "continue";
        const active = await tab.addMockRule({
          urlPattern: pattern,
          action,
          status: action === "fulfill" ? (status ?? 200) : undefined,
          headers: Object.keys(mergedHeaders).length > 0 ? mergedHeaders : undefined,
          body: action === "fulfill" ? (body ?? "") : undefined
        });
        return text(
          ...engine.takeNotices(),
          `Added route (${action}) for "${pattern}". Active routes: ${active.length}.`
        );
      })
  );

  // 25. browser_route_list
  server.registerTool(
    "browser_route_list",
    {
      title: "List active network routes",
      description: "List all active network interception routes registered on the active tab via browser_route.",
      inputSchema: z.object({}),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    () =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const rules = tab.listMockRules();
        if (rules.length === 0) return text(...engine.takeNotices(), "No active network routes.");
        return text(
          ...engine.takeNotices(),
          `Active network routes (${rules.length}):`,
          ...rules.map((r, i) => `${i + 1}. ${r.action} ${r.urlPattern}${r.action === "fulfill" ? ` (status ${r.status ?? 200})` : ""}`)
        );
      })
  );

  // 26. browser_unroute
  server.registerTool(
    "browser_unroute",
    {
      title: "Remove network routes",
      description: "Remove a previously registered network route by pattern, or remove all active routes when pattern is omitted.",
      inputSchema: z.object({
        pattern: z.string().min(1).max(1000).optional().describe("Exact URL pattern to remove. Omit to clear all routes.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ pattern }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const removed = await tab.removeMockRules(pattern);
        if (removed === 0) {
          return text(...engine.takeNotices(), pattern ? `No active route matched "${pattern}".` : "No active routes to remove.");
        }
        return text(
          ...engine.takeNotices(),
          `Removed ${plural(removed, "route")}${pattern ? ` matching "${pattern}"` : ""}. Remaining routes: ${tab.listMockRules().length}.`
        );
      })
  );

  // 27. browser_network_state_set
  server.registerTool(
    "browser_network_state_set",
    {
      title: "Set browser network online or offline state",
      description: 'Switch the active tab between "online" and "offline" network connectivity using CDP Network.emulateNetworkConditions.',
      inputSchema: z.object({
        state: z.enum(["online", "offline"]).describe('Network connectivity state: "online" or "offline".')
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ state }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        await tab.emulate({ networkConditions: state });
        return text(...engine.takeNotices(), `Set network state to ${state}.`);
      })
  );

  // 28. browser_mouse_move_xy
  server.registerTool(
    "browser_mouse_move_xy",
    {
      title: "Move mouse to coordinates",
      description: "Move the mouse pointer to the specified viewport (x, y) coordinates in CSS pixels.",
      inputSchema: z.object({
        element: z.string().min(1).max(300).optional().describe("Optional human-readable description of the target area."),
        x: z.number().finite().describe("Viewport X coordinate in CSS pixels."),
        y: z.number().finite().describe("Viewport Y coordinate in CSS pixels.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: true }
    },
    ({ x, y }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        await tab.mouse({ action: "move", x, y });
        return text(...engine.takeNotices(), `Moved mouse to (${x}, ${y}).`);
      })
  );

  // 29. browser_mouse_click_xy
  server.registerTool(
    "browser_mouse_click_xy",
    {
      title: "Click mouse at coordinates",
      description: "Click the mouse at the specified viewport (x, y) coordinates in CSS pixels and return the updated page outline.",
      inputSchema: z.object({
        element: z.string().min(1).max(300).optional().describe("Optional human-readable description of what is being clicked."),
        x: z.number().finite().describe("Viewport X coordinate in CSS pixels."),
        y: z.number().finite().describe("Viewport Y coordinate in CSS pixels."),
        button: z.enum(["left", "right", "middle"]).optional().describe('Mouse button ("left", "right", or "middle").'),
        clickCount: z.number().int().min(1).max(3).optional().describe("Click count (default 1; 2 for double-click).")
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ x, y, button, clickCount }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const before = tab.mark();
        await tab.mouse({ action: "click", x, y, button, clickCount });
        return report(tab, [`Clicked at (${x}, ${y}).`], { before, snapshot: true });
      })
  );

  // 30. browser_mouse_down
  server.registerTool(
    "browser_mouse_down",
    {
      title: "Press mouse button down",
      description: "Press and hold a mouse button at the current pointer coordinates (or optional x, y coordinates).",
      inputSchema: z.object({
        button: z.enum(["left", "right", "middle"]).default("left").describe('Mouse button to press ("left", "right", or "middle").'),
        x: z.number().finite().optional().describe("Optional X coordinate (defaults to current pointer X)."),
        y: z.number().finite().optional().describe("Optional Y coordinate (defaults to current pointer Y).")
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ button, x, y }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const res = await tab.mouse({ action: "down", x, y, button });
        return text(...engine.takeNotices(), `Pressed ${button} mouse button at (${res.x}, ${res.y}).`);
      })
  );

  // 31. browser_mouse_up
  server.registerTool(
    "browser_mouse_up",
    {
      title: "Release mouse button",
      description: "Release a previously pressed mouse button at the current pointer coordinates (or optional x, y coordinates).",
      inputSchema: z.object({
        button: z.enum(["left", "right", "middle"]).default("left").describe('Mouse button to release ("left", "right", or "middle").'),
        x: z.number().finite().optional().describe("Optional X coordinate (defaults to current pointer X)."),
        y: z.number().finite().optional().describe("Optional Y coordinate (defaults to current pointer Y).")
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ button, x, y }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const res = await tab.mouse({ action: "up", x, y, button });
        return text(...engine.takeNotices(), `Released ${button} mouse button at (${res.x}, ${res.y}).`);
      })
  );

  // 32. browser_mouse_drag_xy
  server.registerTool(
    "browser_mouse_drag_xy",
    {
      title: "Drag mouse between coordinates",
      description: "Press the left mouse button at (startX, startY), drag to (endX, endY), and release.",
      inputSchema: z.object({
        element: z.string().min(1).max(300).optional().describe("Optional description of the drag action."),
        startX: z.number().finite().describe("Start X coordinate in CSS pixels."),
        startY: z.number().finite().describe("Start Y coordinate in CSS pixels."),
        endX: z.number().finite().describe("Destination X coordinate in CSS pixels."),
        endY: z.number().finite().describe("Destination Y coordinate in CSS pixels.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true }
    },
    ({ startX, startY, endX, endY }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const before = tab.mark();
        await tab.mouse({ action: "drag", x: startX, y: startY, endX, endY });
        return report(tab, [`Dragged mouse from (${startX}, ${startY}) to (${endX}, ${endY}).`], { before, snapshot: true });
      })
  );

  // 33. browser_mouse_wheel
  server.registerTool(
    "browser_mouse_wheel",
    {
      title: "Scroll mouse wheel",
      description: "Dispatch a mouse wheel scroll event by (deltaX, deltaY) pixels at the current pointer position.",
      inputSchema: z.object({
        deltaX: z.number().finite().default(0).describe("Horizontal scroll delta in pixels."),
        deltaY: z.number().finite().default(0).describe("Vertical scroll delta in pixels.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: true }
    },
    ({ deltaX, deltaY }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const res = await tab.mouse({ action: "wheel", deltaX, deltaY });
        const info = await tab.refresh();
        return text(...engine.takeNotices(), `Scrolled mouse wheel by (${deltaX}, ${deltaY}) at (${res.x}, ${res.y}).`, pageHeader(tab, info));
      })
  );

  // 34. browser_cookie_list
  server.registerTool(
    "browser_cookie_list",
    {
      title: "List browser cookies",
      description: "List cookies stored in the browser context, optionally filtered by domain or path.",
      inputSchema: z.object({
        domain: z.string().min(1).max(255).optional().describe("Only include cookies whose domain contains this text."),
        path: z.string().min(1).max(1000).optional().describe("Only include cookies matching this path prefix.")
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ domain, path: pathPrefix }) =>
      engine.exclusive(async () => {
        if (!engine.isRunning) return text("No cookies (browser is not running).");
        const all = await engine.getCookies();
        const filtered = all.filter(c => {
          if (domain && !c.domain.toLowerCase().includes(domain.toLowerCase())) return false;
          if (pathPrefix && !c.path.startsWith(pathPrefix)) return false;
          return true;
        });
        if (filtered.length === 0) return text("No matching cookies.");
        return text(
          `${plural(filtered.length, "cookie")}:`,
          ...filtered.map(c => `- ${c.name}=${clip(c.value, 200)} (${c.domain}${c.path}${c.httpOnly ? ", httpOnly" : ""}${c.secure ? ", secure" : ""})`)
        );
      })
  );

  // 35. browser_cookie_get
  server.registerTool(
    "browser_cookie_get",
    {
      title: "Get a cookie by name",
      description: "Get the value and metadata of a specific browser cookie by its exact name.",
      inputSchema: z.object({
        name: z.string().min(1).max(200).describe("Exact cookie name to look up.")
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ name }) =>
      engine.exclusive(async () => {
        if (!engine.isRunning) return text(`Cookie "${name}" not found (browser is not running).`);
        const all = await engine.getCookies();
        const found = all.find(c => c.name === name);
        if (!found) return text(`Cookie "${name}" not found.`);
        return text(JSON.stringify(found, null, 2));
      })
  );

  // 36. browser_cookie_set
  server.registerTool(
    "browser_cookie_set",
    {
      title: "Set a browser cookie",
      description: "Set a cookie in the browser context with name, value, and optional domain/url/path/expires/httpOnly/secure/sameSite.",
      inputSchema: z.object({
        name: z.string().min(1).max(200).describe("Cookie name."),
        value: z.string().max(8000).describe("Cookie value."),
        url: z.string().min(1).max(2000).optional().describe("URL associated with the cookie."),
        domain: z.string().min(1).max(255).optional().describe("Cookie domain."),
        path: z.string().min(1).max(1000).optional().describe('Cookie path (default "/").'),
        expires: z.number().finite().optional().describe("Expiration Unix timestamp in seconds."),
        httpOnly: z.boolean().optional().describe("HttpOnly flag."),
        secure: z.boolean().optional().describe("Secure flag."),
        sameSite: z.enum(["Strict", "Lax", "None"]).optional().describe("SameSite attribute.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ name, value, url, domain, path: cookiePath, expires, httpOnly, secure, sameSite }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        let effectiveUrl = url;
        if (effectiveUrl === undefined && domain === undefined && /^https?:\/\//i.test(tab.url)) {
          effectiveUrl = tab.url;
        }
        await tab.setCookie({ name, value, url: effectiveUrl, domain, path: cookiePath, expires, httpOnly, secure, sameSite });
        return text(...engine.takeNotices(), `Set cookie "${name}".`);
      })
  );

  // 37. browser_cookie_delete
  server.registerTool(
    "browser_cookie_delete",
    {
      title: "Delete a cookie by name",
      description: "Delete a specific cookie by name (and optional domain/url/path) from the browser context.",
      inputSchema: z.object({
        name: z.string().min(1).max(200).describe("Cookie name to delete."),
        domain: z.string().min(1).max(255).optional().describe("Optional domain filter."),
        url: z.string().min(1).max(2000).optional().describe("Optional URL filter."),
        path: z.string().min(1).max(1000).optional().describe("Optional path filter.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: true, openWorldHint: false }
    },
    ({ name, domain, url, path: cookiePath }) =>
      engine.exclusive(async () => {
        if (!engine.isRunning) return text("No cookies to delete (browser is not running).");
        await engine.deleteCookies({ name, domain, url, path: cookiePath });
        return text(...engine.takeNotices(), `Deleted cookie "${name}".`);
      })
  );

  // 38. browser_cookie_clear
  server.registerTool(
    "browser_cookie_clear",
    {
      title: "Clear all browser cookies",
      description: "Delete every cookie stored in the browser context across all domains.",
      inputSchema: z.object({}),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: true, openWorldHint: false }
    },
    () =>
      engine.exclusive(async () => {
        if (!engine.isRunning) return text("No cookies to clear (browser is not running).");
        await engine.clearCookies();
        return text(...engine.takeNotices(), "Cleared all cookies.");
      })
  );

  // 39-43. browser_localstorage_*
  server.registerTool(
    "browser_localstorage_list",
    {
      title: "List localStorage entries",
      description: "List all key/value pairs currently stored in window.localStorage for the active page's origin.",
      inputSchema: z.object({}),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    () =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const items = await tab.storageList("local");
        const keys = Object.keys(items);
        if (keys.length === 0) return text("localStorage is empty.");
        return text(`localStorage (${keys.length}):`, ...keys.map(k => `- ${k} = ${clip(items[k] ?? "", 300)}`));
      })
  );

  server.registerTool(
    "browser_localstorage_get",
    {
      title: "Get a localStorage value",
      description: "Read a single value from window.localStorage by key for the active page's origin.",
      inputSchema: z.object({ key: z.string().min(1).max(1000).describe("The localStorage key to read.") }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ key }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const val = await tab.storageGet("local", key);
        return text(val === null ? `localStorage key "${key}" not found.` : val);
      })
  );

  server.registerTool(
    "browser_localstorage_set",
    {
      title: "Set a localStorage value",
      description: "Write a key/value pair into window.localStorage for the active page's origin.",
      inputSchema: z.object({
        key: z.string().min(1).max(1000).describe("The localStorage key to set."),
        value: z.string().max(500_000).describe("The string value to store.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ key, value }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        await tab.storageSet("local", key, value);
        return text(`Set localStorage["${key}"].`);
      })
  );

  server.registerTool(
    "browser_localstorage_delete",
    {
      title: "Delete a localStorage key",
      description: "Remove a single key from window.localStorage for the active page's origin.",
      inputSchema: z.object({ key: z.string().min(1).max(1000).describe("The localStorage key to delete.") }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: true, openWorldHint: false }
    },
    ({ key }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const existed = await tab.storageDelete("local", key);
        return text(existed ? `Deleted localStorage["${key}"].` : `localStorage key "${key}" did not exist.`);
      })
  );

  server.registerTool(
    "browser_localstorage_clear",
    {
      title: "Clear localStorage",
      description: "Remove all keys from window.localStorage for the active page's origin.",
      inputSchema: z.object({}),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: true, openWorldHint: false }
    },
    () =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        await tab.storageClear("local");
        return text("Cleared localStorage.");
      })
  );

  // 44-48. browser_sessionstorage_*
  server.registerTool(
    "browser_sessionstorage_list",
    {
      title: "List sessionStorage entries",
      description: "List all key/value pairs currently stored in window.sessionStorage for the active page's origin.",
      inputSchema: z.object({}),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    () =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const items = await tab.storageList("session");
        const keys = Object.keys(items);
        if (keys.length === 0) return text("sessionStorage is empty.");
        return text(`sessionStorage (${keys.length}):`, ...keys.map(k => `- ${k} = ${clip(items[k] ?? "", 300)}`));
      })
  );

  server.registerTool(
    "browser_sessionstorage_get",
    {
      title: "Get a sessionStorage value",
      description: "Read a single value from window.sessionStorage by key for the active page's origin.",
      inputSchema: z.object({ key: z.string().min(1).max(1000).describe("The sessionStorage key to read.") }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ key }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const val = await tab.storageGet("session", key);
        return text(val === null ? `sessionStorage key "${key}" not found.` : val);
      })
  );

  server.registerTool(
    "browser_sessionstorage_set",
    {
      title: "Set a sessionStorage value",
      description: "Write a key/value pair into window.sessionStorage for the active page's origin.",
      inputSchema: z.object({
        key: z.string().min(1).max(1000).describe("The sessionStorage key to set."),
        value: z.string().max(500_000).describe("The string value to store.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ key, value }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        await tab.storageSet("session", key, value);
        return text(`Set sessionStorage["${key}"].`);
      })
  );

  server.registerTool(
    "browser_sessionstorage_delete",
    {
      title: "Delete a sessionStorage key",
      description: "Remove a single key from window.sessionStorage for the active page's origin.",
      inputSchema: z.object({ key: z.string().min(1).max(1000).describe("The sessionStorage key to delete.") }),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: true, openWorldHint: false }
    },
    ({ key }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const existed = await tab.storageDelete("session", key);
        return text(existed ? `Deleted sessionStorage["${key}"].` : `sessionStorage key "${key}" did not exist.`);
      })
  );

  server.registerTool(
    "browser_sessionstorage_clear",
    {
      title: "Clear sessionStorage",
      description: "Remove all keys from window.sessionStorage for the active page's origin.",
      inputSchema: z.object({}),
      annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: true, openWorldHint: false }
    },
    () =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        await tab.storageClear("session");
        return text("Cleared sessionStorage.");
      })
  );

  // 49. browser_storage_state
  server.registerTool(
    "browser_storage_state",
    {
      title: "Export browser storage state",
      description:
        "Save cookies and current-origin localStorage in Playwright storageState JSON format to filename (or return the JSON directly if filename is omitted).",
      inputSchema: z.object({
        filename: z.string().min(1).max(1000).optional().describe("Optional path to write the storageState JSON file.")
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ filename }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const state = await engine.exportStorageState(tab);
        if (filename !== undefined) {
          const targetPath = path.resolve(filename);
          ensureParentFolder(targetPath);
          writeFileSync(targetPath, JSON.stringify(state, null, 2), "utf8");
          return text(
            ...engine.takeNotices(),
            `Saved storage state (${plural(state.cookies.length, "cookie")}, ${plural(state.origins.length, "origin")}) to ${targetPath}.`
          );
        }
        return text(...engine.takeNotices(), JSON.stringify(state, null, 2));
      })
  );

  // 50. browser_set_storage_state
  server.registerTool(
    "browser_set_storage_state",
    {
      title: "Restore browser storage state",
      description:
        "Restore cookies and current-origin localStorage from a Playwright storageState JSON file (filename) or inline JSON string (state).",
      inputSchema: z.object({
        filename: z.string().min(1).max(1000).optional().describe("Path to a Playwright storageState JSON file to load."),
        state: z.string().max(2_000_000).optional().describe("Inline Playwright storageState JSON string (alternative to filename).")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ filename, state }) =>
      engine.exclusive(async () => {
        let raw = state;
        if (raw === undefined && filename !== undefined) {
          const targetPath = path.resolve(filename);
          if (!existsSync(targetPath)) throw new ToolError(`Storage state file not found: ${targetPath}`);
          raw = readFileSync(targetPath, "utf8");
        }
        if (!raw) throw new ToolError("Provide either filename or state JSON.");
        let parsed: StorageState;
        try {
          parsed = JSON.parse(raw) as StorageState;
        } catch (error) {
          throw new ToolError(`Invalid storageState JSON: ${error instanceof Error ? error.message : String(error)}`);
        }
        const tab = await engine.tab();
        const res = await engine.importStorageState(parsed, tab);
        return text(
          ...engine.takeNotices(),
          `Restored storage state: ${plural(res.cookiesSet, "cookie")} and ${plural(res.keysSet, "localStorage key")} across ${plural(res.originsRestored, "origin")}.`
        );
      })
  );

  // 51. browser_verify_element_visible
  server.registerTool(
    "browser_verify_element_visible",
    {
      title: "Verify element is visible",
      description:
        "Verify that an element matching role and accessibleName (or ref / element label) is visibly rendered on the page.",
      inputSchema: z.object({
        role: z.string().min(1).max(100).optional().describe('ARIA or implicit HTML role, e.g. "button", "link", "heading".'),
        accessibleName: z.string().min(1).max(300).optional().describe("Accessible name or visible text of the element."),
        ref: z.string().min(1).max(64).optional().describe("Optional element ref from browser_snapshot."),
        element: z.string().min(1).max(300).optional().describe("Optional visible element label.")
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ role, accessibleName, ref, element }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const target = ref?.trim() ? { ref: ref.trim() } : element?.trim() ? { label: element.trim() } : undefined;
        const res = await tab.verifyElement({ target, role, accessibleName });
        return text(...engine.takeNotices(), `${res.passed ? "PASS" : "FAIL"}: ${res.detail}`);
      })
  );

  // 52. browser_verify_text_visible
  server.registerTool(
    "browser_verify_text_visible",
    {
      title: "Verify text is visible",
      description: "Verify that the specified text string is visibly rendered on the current page (ignoring hidden DOM nodes).",
      inputSchema: z.object({
        text: z.string().min(1).max(1000).describe("The text to verify is visible on the page.")
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ text: want }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const res = await tab.verifyText(want);
        return text(...engine.takeNotices(), `${res.passed ? "PASS" : "FAIL"}: ${res.detail}`);
      })
  );

  // 53. browser_verify_list_visible
  server.registerTool(
    "browser_verify_list_visible",
    {
      title: "Verify list items are visible",
      description: "Verify that every item in items[] is visibly rendered on the page (optionally scoped to a container ref or element).",
      inputSchema: z.object({
        element: z.string().min(1).max(300).optional().describe("Optional container element description/label."),
        ref: z.string().min(1).max(64).optional().describe("Optional container element ref from browser_snapshot."),
        items: z.array(z.string().min(1).max(500)).min(1).max(100).describe("List of visible text items to verify.")
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ element, ref, items }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const target = ref?.trim() ? { ref: ref.trim() } : element?.trim() ? { label: element.trim() } : undefined;
        const res = await tab.verifyList(items, target);
        return text(...engine.takeNotices(), `${res.passed ? "PASS" : "FAIL"}: ${res.detail}`);
      })
  );

  // 54. browser_verify_value
  server.registerTool(
    "browser_verify_value",
    {
      title: "Verify form field value",
      description: 'Verify that a form control (textbox, checkbox, radio, combobox, or slider) identified by ref or element has the expected value.',
      inputSchema: z.object({
        type: z.enum(["textbox", "checkbox", "radio", "combobox", "slider"]).optional().describe("Control type."),
        element: z.string().min(1).max(300).optional().describe("Human-readable element label (fallback if ref is omitted)."),
        ref: z.string().min(1).max(64).optional().describe("Element ref from browser_snapshot."),
        value: z.string().max(20_000).describe('Expected value ("true"/"false" for checkboxes/radios).')
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ type, element, ref, value }) =>
      engine.exclusive(async () => {
        const target = compatTarget(ref, element, "verify value for");
        const tab = await engine.tab();
        const res = await tab.verifyValue(target, value, type);
        return text(...engine.takeNotices(), `${res.passed ? "PASS" : "FAIL"}: ${res.detail}`);
      })
  );

  // 55. browser_generate_locator
  server.registerTool(
    "browser_generate_locator",
    {
      title: "Generate stable locator for element",
      description: "Generate both a verified unique CSS selector and a Playwright locator expression for an element identified by ref or element label.",
      inputSchema: z.object({
        element: z.string().min(1).max(300).optional().describe("Human-readable element description/label (fallback if ref is omitted)."),
        ref: z.string().min(1).max(64).optional().describe("Element ref from browser_snapshot.")
      }),
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false }
    },
    ({ element, ref }) =>
      engine.exclusive(async () => {
        const target = compatTarget(ref, element, "generate locator for");
        const tab = await engine.tab();
        const loc = await tab.generateLocator(target);
        return text(
          ...engine.takeNotices(),
          `Playwright locator: ${loc.playwrightLocator}`,
          `CSS selector: ${loc.cssSelector}`
        );
      })
  );

  // 56. browser_start_tracing
  server.registerTool(
    "browser_start_tracing",
    {
      title: "Start performance tracing",
      description: "Start recording a Chrome DevTools performance trace on the active tab via CDP Tracing.start.",
      inputSchema: z.object({}),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: false }
    },
    () =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const started = await tab.traceStart({});
        return text(...engine.takeNotices(), `Started tracing (categories: ${started.categories}). Call browser_stop_tracing to finish.`);
      })
  );

  // 57. browser_stop_tracing
  server.registerTool(
    "browser_stop_tracing",
    {
      title: "Stop performance tracing",
      description: "Stop the active performance trace, optionally save the raw Chrome trace JSON to filename, and return summary metrics.",
      inputSchema: z.object({
        filename: z.string().min(1).max(1000).optional().describe("Optional path to write the raw Chrome trace JSON file.")
      }),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: false }
    },
    ({ filename }) =>
      engine.exclusive(async () => {
        const tab = await engine.tab();
        const summary = await tab.traceStop(filename);
        return text(...engine.takeNotices(), ...formatTraceSummary(summary));
      })
  );
}
