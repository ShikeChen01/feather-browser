/**
 * One browser tab: everything the tools do to a page goes through here via
 * standard Chrome DevTools Protocol (CDP) over Feather Browser v1.5.0
 * (memory-tuned WebView2 on Windows, memory-tuned Chromium on Linux/macOS).
 */
import { readFileSync, statSync } from "node:fs";
import path from "node:path";

import { CdpClosedError, CdpConnection, CdpError, type CdpEvent, CdpTimeoutError } from "./cdp.js";
import { type Config, MAX_FULL_PAGE_HEIGHT } from "./config.js";

const AGENT_SOURCE = readFileSync(new URL("../page/agent.js", import.meta.url), "utf8");
const AGENT_VERSION = Number(/var VERSION = (\d+);/.exec(AGENT_SOURCE)?.[1] ?? Number.NaN);
if (!Number.isInteger(AGENT_VERSION)) throw new Error("page/agent.js does not declare its VERSION");
const NEEDS_INSTALL = "__fmcp_install__";

/** An error whose message is written for the model and already says what to do next. */
export class ToolError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "ToolError";
  }
}

export interface PageInfo {
  title: string;
  url: string;
  /** Identifies the loaded document: it changes on every page load, even to the same address. */
  doc: string;
  readyState: string;
  scrollX: number;
  scrollY: number;
  scrollHeight: number;
  scrollWidth: number;
  viewportWidth: number;
  viewportHeight: number;
}

export interface Control {
  ref: string;
  kind: string;
  label: string;
  tag: string;
  value?: string;
  type?: string;
  checked?: boolean;
  disabled?: boolean;
  href?: string;
  options?: string[];
}

export interface Outline extends PageInfo {
  lines: string[];
  controls: Control[];
  /** The page is too large: the outline stops early. */
  truncated: boolean;
  /** Styles were too slow to read, so parts hidden by CSS may be included. */
  styleLimited: boolean;
}

/** How a tool call points at an element. Exactly one field is set. */
export interface Target {
  ref?: string;
  selector?: string;
  label?: string;
}

interface Located {
  desc: string;
  ref: string;
  x: number;
  y: number;
  width: number;
  height: number;
  viewportWidth: number;
  viewportHeight: number;
  matches?: number;
  /** Has a box in script geometry. */
  sized: boolean;
  /** That box's centre lies inside the viewport. */
  inView: boolean;
  disabled?: boolean;
}

/** A located element, plus what the engine's own hit test said about it. */
interface Revealed extends Located {
  /** A real pointer at (x, y) lands on the element. */
  reachable: boolean;
  /** Why not, when it does not. */
  obstacle?: string;
}

export type EncodedValue =
  | { t: "null" | "undefined" }
  | { t: "string"; v: string }
  | { t: "number"; v: number }
  | { t: "boolean"; v: boolean }
  | { t: "json"; j: string }
  | { t: "element"; s: string; ref: string }
  | { t: "list"; items: EncodedValue[]; total: number }
  | { t: "other"; s: string };

interface EvalOutcome {
  value?: EncodedValue;
  thrown?: string;
  pending?: string;
}

interface EvaluateReply {
  result?: { value?: unknown };
  exceptionDetails?: { text?: string; exception?: { description?: string } };
}

export interface ClickResult {
  desc: string;
  ref: string;
  /** Set when the click was delivered from script instead of with the pointer: the reason. */
  fallback?: string;
  /** Set when a script click on a link left the page as it was: where the link points. */
  unopened?: string;
  matches?: number;
}

/** Where a tab was before an action, to tell afterwards whether the action loaded a new page. */
export interface PageMark {
  url: string;
  doc: string | undefined;
}

export interface TypeResult {
  desc: string;
  ref: string;
  /** True when keystrokes did not produce the text and the value was set directly. */
  forced: boolean;
  matches?: number;
}

export interface Screenshot {
  png: Buffer;
  width: number;
  height: number;
  /** Full page height when the capture had to stop short of it. */
  cutFrom?: number;
}

export interface HoverResult {
  desc: string;
  ref: string;
  reachable: boolean;
  fallback?: string;
  matches?: number;
}

export interface DragResult {
  sourceDesc: string;
  targetDesc: string;
  sourceRef: string;
  targetRef: string;
  fallback?: string;
}

export interface ResizeResult {
  width: number;
  height: number;
  deviceScaleFactor: number;
  reset: boolean;
}

export interface UploadFileResult {
  desc: string;
  ref: string;
  names: string[];
  count: number;
  totalBytes: number;
}

export interface FillField {
  ref?: string | undefined;
  selector?: string | undefined;
  label?: string | undefined;
  value: string | boolean | string[];
}

export interface FillFieldOutcome {
  desc: string;
  ref: string;
  action: "typed" | "selected" | "checked" | "unchecked" | "uploaded";
  detail?: string;
}

export interface ConsoleEntry {
  id: number;
  level: string;
  text: string;
  url: string;
  timestampMs: number;
}

export interface DialogEntry {
  id: number;
  kind: string;
  message: string;
  defaultValue?: string;
  accepted: boolean;
  response?: string;
  url: string;
  timestampMs: number;
}

export interface NetworkHeader {
  name: string;
  value: string;
}

export interface NetworkEntry {
  id: number;
  method: string;
  url: string;
  finalUrl: string;
  status: number;
  statusText: string;
  ok: boolean;
  blocked: boolean;
  isSubresource: boolean;
  contentType?: string;
  error?: string;
  requestBytes: number;
  responseBytes: number;
  durationMs: number;
  timestampMs: number;
}

export interface NetworkEntryDetail extends NetworkEntry {
  requestHeaders: NetworkHeader[];
  responseHeaders: NetworkHeader[];
  bodyPreview?: string;
}

export interface PdfOptions {
  landscape?: boolean | undefined;
  printBackground?: boolean | undefined;
  scale?: number | undefined;
  paperWidth?: number | undefined;
  paperHeight?: number | undefined;
  marginTop?: number | undefined;
  marginBottom?: number | undefined;
  marginLeft?: number | undefined;
  marginRight?: number | undefined;
  pageRanges?: string | undefined;
}

export interface CookieSpec {
  name: string;
  value: string;
  url?: string | undefined;
  domain?: string | undefined;
  path?: string | undefined;
  secure?: boolean | undefined;
  httpOnly?: boolean | undefined;
  sameSite?: "Strict" | "Lax" | "None" | undefined;
  expires?: number | undefined;
}

export interface NetworkMockRule {
  urlPattern: string;
  action: "fulfill" | "abort" | "continue";
  status?: number | undefined;
  headers?: Record<string, string> | undefined;
  body?: string | undefined;
  errorReason?: string | undefined;
}

export interface EmulateOptions {
  media?: "screen" | "print" | "" | undefined;
  colorScheme?: "light" | "dark" | "" | undefined;
  reducedMotion?: "reduce" | "no-preference" | "" | undefined;
  userAgent?: string | undefined;
  acceptLanguage?: string | undefined;
  platform?: string | undefined;
  timezone?: string | undefined;
  locale?: string | undefined;
  latitude?: number | undefined;
  longitude?: number | undefined;
  accuracy?: number | undefined;
  clearGeolocation?: boolean | undefined;
  javascriptDisabled?: boolean | undefined;
  cacheDisabled?: boolean | undefined;
}

const MAX_UPLOAD_FILE_BYTES = 8 * 1024 * 1024;
const MAX_UPLOAD_TOTAL_BYTES = 16 * 1024 * 1024;

const MIME_BY_EXT: Record<string, string> = {
  ".txt": "text/plain",
  ".html": "text/html",
  ".htm": "text/html",
  ".css": "text/css",
  ".js": "application/javascript",
  ".mjs": "application/javascript",
  ".json": "application/json",
  ".xml": "application/xml",
  ".csv": "text/csv",
  ".md": "text/markdown",
  ".pdf": "application/pdf",
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".gif": "image/gif",
  ".webp": "image/webp",
  ".svg": "image/svg+xml",
  ".ico": "image/x-icon",
  ".zip": "application/zip",
  ".gz": "application/gzip",
  ".mp3": "audio/mpeg",
  ".mp4": "video/mp4",
  ".wav": "audio/wav",
  ".wasm": "application/wasm"
};

function mimeFromPath(filePath: string): string {
  return MIME_BY_EXT[path.extname(filePath).toLowerCase()] ?? "application/octet-stream";
}

function parseBoolValue(value: string | boolean | string[], desc: string): boolean {
  if (typeof value === "boolean") return value;
  if (typeof value === "string") {
    const low = value.trim().toLowerCase();
    if (low === "true" || low === "1" || low === "yes" || low === "on") return true;
    if (low === "false" || low === "0" || low === "no" || low === "off") return false;
  }
  throw new ToolError(`${desc} expects a boolean value (true or false).`);
}

const HINTS: Record<string, string> = {
  unknown_ref: "Refs come from the page outline: call feather_snapshot and use a ref from it.",
  stale_ref: "The page changed since that outline: call feather_snapshot for current refs.",
  no_match: "Call feather_snapshot to see what is on the page.",
  no_target: "",
  invalid_selector: "",
  not_editable: "Use feather_click for buttons and links, feather_select_option for drop-down lists.",
  not_select: "Use feather_click for checkboxes, radio buttons and custom drop-downs.",
  no_option: "",
  not_toggle: "Use feather_click or feather_type for non-toggle controls.",
  not_file_input: 'Point at an <input type="file"> element (use feather_snapshot with mode="controls" to find its ref).',
  single_file_only: "Pass a single file path for this input, or point at an input with the multiple attribute.",
  file_attach_failed: ""
};

function sleep(ms: number): Promise<void> {
  return new Promise(resolve => setTimeout(resolve, ms));
}

/** JSON for embedding in page script. U+2028 and U+2029 are escaped: older parsers treat them as line breaks. */
const LINE_SEPARATORS = new RegExp("[" + String.fromCharCode(0x2028, 0x2029) + "]", "g");
function forScript(value: unknown): string {
  return JSON.stringify(value).replace(LINE_SEPARATORS, ch => String.fromCharCode(92) + "u" + ch.charCodeAt(0).toString(16));
}

interface KeyStroke {
  key: string;
  code: string;
  vk: number;
  text?: string;
}

const NAMED_KEYS: Record<string, KeyStroke> = {
  enter: { key: "Enter", code: "Enter", vk: 13, text: "\r" },
  return: { key: "Enter", code: "Enter", vk: 13, text: "\r" },
  tab: { key: "Tab", code: "Tab", vk: 9 },
  escape: { key: "Escape", code: "Escape", vk: 27 },
  esc: { key: "Escape", code: "Escape", vk: 27 },
  backspace: { key: "Backspace", code: "Backspace", vk: 8 },
  delete: { key: "Delete", code: "Delete", vk: 46 },
  insert: { key: "Insert", code: "Insert", vk: 45 },
  space: { key: " ", code: "Space", vk: 32, text: " " },
  arrowleft: { key: "ArrowLeft", code: "ArrowLeft", vk: 37 },
  arrowup: { key: "ArrowUp", code: "ArrowUp", vk: 38 },
  arrowright: { key: "ArrowRight", code: "ArrowRight", vk: 39 },
  arrowdown: { key: "ArrowDown", code: "ArrowDown", vk: 40 },
  left: { key: "ArrowLeft", code: "ArrowLeft", vk: 37 },
  up: { key: "ArrowUp", code: "ArrowUp", vk: 38 },
  right: { key: "ArrowRight", code: "ArrowRight", vk: 39 },
  down: { key: "ArrowDown", code: "ArrowDown", vk: 40 },
  home: { key: "Home", code: "Home", vk: 36 },
  end: { key: "End", code: "End", vk: 35 },
  pageup: { key: "PageUp", code: "PageUp", vk: 33 },
  pagedown: { key: "PageDown", code: "PageDown", vk: 34 }
};
for (let n = 1; n <= 12; n++) NAMED_KEYS[`f${n}`] = { key: `F${n}`, code: `F${n}`, vk: 111 + n };

const MODIFIER_BITS: Record<string, number> = {
  alt: 1,
  option: 1,
  control: 2,
  ctrl: 2,
  meta: 4,
  cmd: 4,
  command: 4,
  win: 4,
  shift: 8
};

/** Parses "Enter", "a", "Control+A", "Shift+Tab" into a CDP key event. */
export function parseKey(combo: string): { stroke: KeyStroke; modifiers: number; display: string } {
  // "+" is both the separator and a key: "+" alone, or "Control++".
  let name: string;
  let parts: string[];
  if (combo === "+") {
    name = "+";
    parts = [];
  } else if (combo.endsWith("++")) {
    name = "+";
    parts = combo.slice(0, -2).split("+");
  } else {
    parts = combo.split("+");
    name = parts.pop() ?? "";
  }
  parts = parts.map(part => part.trim());
  name = name.length > 1 ? name.trim() : name;
  let modifiers = 0;
  for (const part of parts) {
    const bit = MODIFIER_BITS[part.toLowerCase()];
    if (bit === undefined) {
      throw new ToolError(`Unknown modifier "${part}" in key "${combo}". Modifiers are Control, Shift, Alt and Meta, e.g. "Control+A".`);
    }
    modifiers |= bit;
  }
  if (name === "") throw new ToolError(`"${combo}" names no key. Examples: "Enter", "Tab", "Escape", "ArrowDown", "a", "Control+A".`);
  const named = NAMED_KEYS[name.toLowerCase()];
  let stroke: KeyStroke;
  if (named) {
    stroke = { ...named };
  } else if ([...name].length === 1) {
    const upper = name.toUpperCase();
    if (/^[A-Z]$/.test(upper)) stroke = { key: name, code: `Key${upper}`, vk: upper.charCodeAt(0), text: name };
    else if (/^[0-9]$/.test(name)) stroke = { key: name, code: `Digit${name}`, vk: name.charCodeAt(0), text: name };
    else stroke = { key: name, code: "", vk: 0, text: name };
  } else {
    throw new ToolError(
      `Unknown key "${name}". Use a single character or one of: Enter, Tab, Escape, Backspace, Delete, Space, ArrowLeft, ArrowRight, ArrowUp, ArrowDown, Home, End, PageUp, PageDown, F1-F12.`
    );
  }
  // With Control, Alt or Meta held, a key is a shortcut and types nothing.
  if ((modifiers & 7) !== 0) delete stroke.text;
  return { stroke, modifiers, display: [...parts, named ? named.key === " " ? "Space" : named.key : name].join("+") };
}

interface NetworkEventRecord extends NetworkEntryDetail {
  cdpRequestId: string;
  startTs: number;
}

const MAX_EVENT_LOG_ENTRIES = 2000;

function isTransientContextError(error: unknown): boolean {
  const msg = error instanceof Error ? error.message : String(error);
  return /Execution context was destroyed|Cannot find context with specified id|Inspected target navigated or closed/i.test(msg);
}

function isErrorPageUrl(url: string): boolean {
  return /^(?:chrome-error|edge-error):/i.test(url);
}

function headersObjectToList(raw: unknown): NetworkHeader[] {
  if (!raw || typeof raw !== "object") return [];
  const list: NetworkHeader[] = [];
  for (const [name, value] of Object.entries(raw as Record<string, unknown>)) {
    if (value !== undefined && value !== null) list.push({ name, value: String(value) });
  }
  return list;
}

/** Iterative glob matcher supporting `*`, `?`, and `\*`/`\?` escapes (matches Feather's FetchPattern). */
function wildcardMatch(pattern: string, text: string): boolean {
  if (pattern === "" || pattern === "*") return true;
  let pi = 0;
  let ti = 0;
  let starPi = -1;
  let starTi = 0;
  while (ti < text.length) {
    if (pi < pattern.length) {
      if (pattern[pi] === "\\" && pi + 1 < pattern.length) {
        if (pattern[pi + 1] === text[ti]) {
          pi += 2;
          ti += 1;
          continue;
        }
      } else if (pattern[pi] === "*") {
        starPi = pi;
        starTi = ti;
        pi += 1;
        continue;
      } else if (pattern[pi] === "?" || pattern[pi] === text[ti]) {
        pi += 1;
        ti += 1;
        continue;
      }
    }
    if (starPi !== -1) {
      starTi += 1;
      ti = starTi;
      pi = starPi + 1;
    } else {
      return false;
    }
  }
  while (pi < pattern.length && pattern[pi] === "*") pi += 1;
  return pi === pattern.length;
}

export class Tab {
  private sessionId: string | undefined;
  private unsubEvents: (() => void) | undefined;
  private history: string[] = [];
  private historyIndex = -1;
  private cached: { selector: string; outline: Outline } | undefined;
  private customViewport: { width: number; height: number; deviceScaleFactor: number } | undefined;
  private eventConsole: ConsoleEntry[] = [];
  private nextConsoleId = 1;
  private eventDialogs: DialogEntry[] = [];
  private nextDialogId = 1;
  private dialogPolicy: { accept: boolean; promptText?: string } = { accept: false };
  private pendingDialog:
    | {
        kind: string;
        message: string;
        defaultValue?: string;
        url: string;
        timestampMs: number;
        accepted: boolean;
        response?: string;
        recorded: boolean;
      }
    | undefined;
  private mainFrameIdCache: string | undefined;
  private loadingMainFrame = false;
  private docLoadErrorSeq = 0;
  private lastDocLoadError: string | undefined;
  private eventNetwork = new Map<string, NetworkEventRecord>();
  private eventNetworkOrder: string[] = [];
  private nextNetworkId = 1;
  private mockRules: NetworkMockRule[] = [];
  private emulatedMedia: string | undefined;
  private emulatedColorScheme: string | undefined;
  private emulatedReducedMotion: string | undefined;
  private emulatedUserAgent = "";
  /** Last known address and title, for listings that must not touch the page. */
  url = "about:blank";
  title = "";
  private doc: string | undefined;

  constructor(
    readonly id: string,
    readonly targetId: string,
    private readonly conn: CdpConnection,
    private readonly cfg: Config
  ) {}

  dispose(): void {
    this.unsubEvents?.();
    this.unsubEvents = undefined;
    this.eventConsole = [];
    this.eventDialogs = [];
    this.pendingDialog = undefined;
    this.eventNetwork.clear();
    this.eventNetworkOrder = [];
    this.mockRules = [];
  }

  // ---- Talking to the page ------------------------------------------------

  /** The tab's CDP session, attached on first use. */
  private async session(): Promise<string> {
    if (!this.sessionId) {
      const attached = await this.conn.send<{ sessionId: string }>("Target.attachToTarget", {
        targetId: this.targetId,
        flatten: true
      });
      this.sessionId = attached.sessionId;
      this.unsubEvents = this.conn.onEvent(event => this.onCdpEvent(event));
      await Promise.allSettled([
        this.conn.send("Runtime.enable", {}, { sessionId: this.sessionId, timeoutMs: this.cfg.commandTimeoutMs }),
        this.conn.send("Page.enable", {}, { sessionId: this.sessionId, timeoutMs: this.cfg.commandTimeoutMs }),
        this.conn.send("Network.enable", {}, { sessionId: this.sessionId, timeoutMs: this.cfg.commandTimeoutMs }),
        this.conn
          .send<{ frameTree?: { frame?: { id?: string } } }>("Page.getFrameTree", {}, { sessionId: this.sessionId, timeoutMs: this.cfg.commandTimeoutMs })
          .then(tree => {
            if (typeof tree.frameTree?.frame?.id === "string") this.mainFrameIdCache = tree.frameTree.frame.id;
          })
      ]);
    }
    return this.sessionId;
  }

  private recordDialog(
    open: NonNullable<Tab["pendingDialog"]>,
    accepted: boolean,
    userInput: string | undefined
  ): void {
    if (open.recorded) return;
    open.recorded = true;
    if (this.pendingDialog === open) this.pendingDialog = undefined;
    const entry: DialogEntry = {
      id: this.nextDialogId++,
      kind: open.kind,
      message: open.message,
      ...(open.defaultValue !== undefined ? { defaultValue: open.defaultValue } : {}),
      accepted,
      ...(open.kind === "prompt" && accepted && userInput !== undefined ? { response: userInput } : {}),
      url: open.url,
      timestampMs: open.timestampMs
    };
    this.eventDialogs.push(entry);
    if (this.eventDialogs.length > MAX_EVENT_LOG_ENTRIES) this.eventDialogs.shift();
  }

  private onCdpEvent(event: CdpEvent): void {
    if (event.sessionId !== this.sessionId) return;
    const params = event.params;
    switch (event.method) {
      case "Runtime.consoleAPICalled": {
        const level = typeof params.type === "string" ? params.type : "log";
        const args = Array.isArray(params.args) ? params.args : [];
        const parts: string[] = [];
        for (const item of args) {
          if (!item || typeof item !== "object") continue;
          const obj = item as { value?: unknown; description?: unknown; type?: unknown };
          if (typeof obj.value === "string") parts.push(obj.value);
          else if (obj.value !== undefined) {
            if (typeof obj.value === "object" && obj.value !== null) {
              try {
                parts.push(JSON.stringify(obj.value));
              } catch {
                parts.push(typeof obj.description === "string" ? obj.description : String(obj.value));
              }
            } else {
              parts.push(String(obj.value));
            }
          } else if (typeof obj.description === "string") parts.push(obj.description);
          else if (typeof obj.type === "string") parts.push(obj.type);
        }
        const timestampMs =
          typeof params.timestamp === "number" && params.timestamp > 1e11 ? Math.round(params.timestamp) : Date.now();
        this.eventConsole.push({ id: this.nextConsoleId++, level, text: parts.join(" "), url: this.url, timestampMs });
        if (this.eventConsole.length > MAX_EVENT_LOG_ENTRIES) this.eventConsole.shift();
        break;
      }
      case "Runtime.exceptionThrown": {
        const details = params.exceptionDetails as
          | { text?: string; url?: string; exception?: { description?: string; value?: unknown } }
          | undefined;
        const text =
          details?.exception?.description ??
          (details?.exception?.value !== undefined ? String(details.exception.value) : undefined) ??
          details?.text ??
          "Uncaught exception";
        const url = typeof details?.url === "string" && details.url ? details.url : this.url;
        const timestampMs =
          typeof params.timestamp === "number" && params.timestamp > 1e11 ? Math.round(params.timestamp) : Date.now();
        this.eventConsole.push({ id: this.nextConsoleId++, level: "error", text, url, timestampMs });
        if (this.eventConsole.length > MAX_EVENT_LOG_ENTRIES) this.eventConsole.shift();
        break;
      }
      case "Page.frameStartedLoading": {
        const frameId = typeof params.frameId === "string" ? params.frameId : "";
        if (!this.mainFrameIdCache || frameId === this.mainFrameIdCache) {
          this.loadingMainFrame = true;
        }
        break;
      }
      case "Page.frameStoppedLoading": {
        const frameId = typeof params.frameId === "string" ? params.frameId : "";
        if (!this.mainFrameIdCache || frameId === this.mainFrameIdCache) {
          this.loadingMainFrame = false;
        }
        break;
      }
      case "Page.frameNavigated": {
        const frame = params.frame as { id?: unknown; parentId?: unknown } | undefined;
        if (frame && !frame.parentId && typeof frame.id === "string") {
          this.mainFrameIdCache = frame.id;
        }
        break;
      }
      case "Page.javascriptDialogOpening": {
        const kind = typeof params.type === "string" ? params.type : "alert";
        const defaultPrompt =
          typeof params.defaultPrompt === "string" && params.defaultPrompt !== "" ? params.defaultPrompt : undefined;
        const accept = kind === "alert" ? true : this.dialogPolicy.accept;
        const promptText =
          kind === "prompt" && accept
            ? (this.dialogPolicy.promptText ?? defaultPrompt ?? "")
            : undefined;
        const open: NonNullable<Tab["pendingDialog"]> = {
          kind,
          message: typeof params.message === "string" ? params.message : "",
          ...(defaultPrompt !== undefined ? { defaultValue: defaultPrompt } : {}),
          url: typeof params.url === "string" && params.url ? params.url : this.url,
          timestampMs: Date.now(),
          accepted: accept,
          ...(promptText !== undefined ? { response: promptText } : {}),
          recorded: false
        };
        this.pendingDialog = open;
        // Chromium / WebView2 blocks renderer execution until Page.handleJavaScriptDialog is sent.
        const sessionId = this.sessionId;
        if (sessionId) {
          const respondParams: Record<string, unknown> = { accept };
          if (promptText !== undefined) respondParams.promptText = promptText;
          void this.conn
            .send("Page.handleJavaScriptDialog", respondParams, {
              sessionId,
              timeoutMs: this.cfg.commandTimeoutMs
            })
            .then(() => {
              // Ensure the entry is recorded even if a runtime omits Page.javascriptDialogClosed.
              this.recordDialog(open, accept, promptText);
            })
            .catch(() => undefined);
        }
        break;
      }
      case "Page.javascriptDialogClosed": {
        if (!this.pendingDialog) break;
        const open = this.pendingDialog;
        const accepted = typeof params.result === "boolean" ? params.result : open.accepted;
        const userInput = typeof params.userInput === "string" ? params.userInput : open.response;
        this.recordDialog(open, accepted, userInput);
        break;
      }
      case "Network.requestWillBeSent": {
        const cdpRequestId = typeof params.requestId === "string" ? params.requestId : "";
        if (!cdpRequestId) break;
        const req = (params.request && typeof params.request === "object" ? params.request : {}) as {
          url?: unknown;
          method?: unknown;
          headers?: unknown;
          postData?: unknown;
        };
        const url = typeof req.url === "string" ? req.url : "";
        const method = typeof req.method === "string" ? req.method : "GET";
        const resourceType = typeof params.type === "string" ? params.type : "";
        const startTs = typeof params.timestamp === "number" ? params.timestamp : 0;
        const timestampMs = typeof params.wallTime === "number" ? Math.round(params.wallTime * 1000) : Date.now();
        const requestBytes = typeof req.postData === "string" ? Buffer.byteLength(req.postData, "utf8") : 0;
        const existing = this.eventNetwork.get(cdpRequestId);
        if (existing) {
          // Preserve request id and original URL across HTTP redirects.
          existing.finalUrl = url || existing.finalUrl;
          existing.method = method;
          existing.requestHeaders = headersObjectToList(req.headers);
          break;
        }
        const record: NetworkEventRecord = {
          cdpRequestId,
          startTs,
          id: this.nextNetworkId++,
          method,
          url,
          finalUrl: url,
          status: 0,
          statusText: "",
          ok: false,
          blocked: false,
          isSubresource: resourceType !== "Document",
          requestBytes,
          responseBytes: 0,
          durationMs: 0,
          timestampMs,
          requestHeaders: headersObjectToList(req.headers),
          responseHeaders: []
        };
        this.eventNetworkOrder.push(cdpRequestId);
        while (this.eventNetworkOrder.length > MAX_EVENT_LOG_ENTRIES) {
          const oldest = this.eventNetworkOrder.shift();
          if (oldest !== undefined) this.eventNetwork.delete(oldest);
        }
        this.eventNetwork.set(cdpRequestId, record);
        break;
      }
      case "Network.responseReceived": {
        const cdpRequestId = typeof params.requestId === "string" ? params.requestId : "";
        const record = this.eventNetwork.get(cdpRequestId);
        if (!record) break;
        const res = (params.response && typeof params.response === "object" ? params.response : {}) as {
          url?: unknown;
          status?: unknown;
          statusText?: unknown;
          headers?: unknown;
          mimeType?: unknown;
          encodedDataLength?: unknown;
        };
        if (typeof res.url === "string" && res.url) record.finalUrl = res.url;
        if (typeof res.status === "number") {
          record.status = res.status;
          record.ok = res.status >= 200 && res.status < 400;
        }
        if (typeof res.statusText === "string") record.statusText = res.statusText;
        record.responseHeaders = headersObjectToList(res.headers);
        const headerCt = record.responseHeaders.find(h => h.name.toLowerCase() === "content-type")?.value;
        const ct = headerCt ?? (typeof res.mimeType === "string" && res.mimeType ? res.mimeType : undefined);
        if (ct !== undefined) record.contentType = ct;
        if (typeof res.encodedDataLength === "number" && res.encodedDataLength >= 0) record.responseBytes = res.encodedDataLength;
        if (typeof params.timestamp === "number" && record.startTs > 0) {
          record.durationMs = Math.max(0, Math.round((params.timestamp - record.startTs) * 1000));
        }
        break;
      }
      case "Network.loadingFinished": {
        const cdpRequestId = typeof params.requestId === "string" ? params.requestId : "";
        const record = this.eventNetwork.get(cdpRequestId);
        if (!record) break;
        if (typeof params.encodedDataLength === "number" && params.encodedDataLength > 0) {
          record.responseBytes = params.encodedDataLength;
        }
        if (typeof params.timestamp === "number" && record.startTs > 0) {
          record.durationMs = Math.max(0, Math.round((params.timestamp - record.startTs) * 1000));
        }
        break;
      }
      case "Network.loadingFailed": {
        const cdpRequestId = typeof params.requestId === "string" ? params.requestId : "";
        const record = this.eventNetwork.get(cdpRequestId);
        if (!record) break;
        const errorText = typeof params.errorText === "string" && params.errorText ? params.errorText : "Request failed";
        record.ok = false;
        record.error = errorText;
        record.blocked = typeof params.blockedReason === "string" || /blocked/i.test(errorText);
        if (typeof params.timestamp === "number" && record.startTs > 0) {
          record.durationMs = Math.max(0, Math.round((params.timestamp - record.startTs) * 1000));
        }
        if (!record.isSubresource && params.canceled !== true && !/ERR_ABORTED/i.test(errorText)) {
          this.docLoadErrorSeq++;
          this.lastDocLoadError = errorText;
        }
        break;
      }
      case "Fetch.requestPaused": {
        this.onFetchRequestPaused(params);
        break;
      }
      default:
        break;
    }
  }

  private onFetchRequestPaused(params: Record<string, unknown>): void {
    const sessionId = this.sessionId;
    const requestId = typeof params.requestId === "string" ? params.requestId : "";
    if (!sessionId || !requestId) return;
    const req = (params.request && typeof params.request === "object" ? params.request : {}) as { url?: unknown };
    const url = typeof req.url === "string" ? req.url : "";
    const matched = this.mockRules.find(rule => wildcardMatch(rule.urlPattern, url));
    const sendOpts = { sessionId, timeoutMs: this.cfg.commandTimeoutMs };
    if (!matched || matched.action === "continue") {
      const continueParams: Record<string, unknown> = { requestId };
      if (matched?.headers && Object.keys(matched.headers).length > 0) {
        continueParams.headers = Object.entries(matched.headers).map(([name, value]) => ({ name, value }));
      }
      void this.conn.send("Fetch.continueRequest", continueParams, sendOpts).catch(() => undefined);
      return;
    }
    if (matched.action === "abort") {
      void this.conn
        .send("Fetch.failRequest", { requestId, errorReason: matched.errorReason ?? "Failed" }, sendOpts)
        .catch(() => undefined);
      return;
    }
    const responseHeaders = Object.entries(matched.headers ?? {}).map(([name, value]) => ({ name, value }));
    const fulfillParams: Record<string, unknown> = {
      requestId,
      responseCode: matched.status ?? 200,
      responseHeaders
    };
    if (matched.body !== undefined) {
      fulfillParams.body = Buffer.from(matched.body, "utf8").toString("base64");
    }
    void this.conn.send("Fetch.fulfillRequest", fulfillParams, sendOpts).catch(() => undefined);
  }

  async send<T = Record<string, unknown>>(method: string, params: object = {}, timeoutMs?: number): Promise<T> {
    try {
      const sessionId = await this.session();
      return await this.conn.send<T>(method, params, { sessionId, timeoutMs: timeoutMs ?? this.cfg.commandTimeoutMs });
    } catch (error) {
      throw this.explain(error);
    }
  }

  private explain(error: unknown): Error {
    if (error instanceof CdpTimeoutError) {
      return new ToolError(
        `Feather did not answer within ${Math.round(error.timeoutMs / 1000)} s (tab ${this.id}). The tab may still be busy with a slow page: wait and try again, or close it with feather_close_tab and reopen the page.`
      );
    }
    if (error instanceof CdpClosedError) {
      return new ToolError("Feather stopped running, so its open tabs are gone. Call the tool again: Feather restarts automatically.");
    }
    if (error instanceof CdpError && /worker crashed|target crashed|Aw, Snap/i.test(error.message)) {
      return new ToolError(
        `The page in tab ${this.id} crashed the renderer process. Close the tab with feather_close_tab and open the page again with feather_new_tab.`
      );
    }
    if (error instanceof CdpError && /No target with given id|No session with given id|target .*not found/i.test(error.message)) {
      return new ToolError(`Tab ${this.id} no longer exists. Call feather_list_tabs to see the open tabs.`);
    }
    return error instanceof Error ? error : new Error(String(error));
  }

  /** Runs an expression in the page and returns its (JSON-friendly) value. */
  async evalRaw(expression: string, timeoutMs?: number): Promise<unknown> {
    const reply = await this.send<EvaluateReply>("Runtime.evaluate", { expression, returnByValue: true }, timeoutMs);
    if (reply.exceptionDetails) {
      const detail = reply.exceptionDetails.exception?.description ?? reply.exceptionDetails.text ?? "unknown error";
      throw new Error(`A script failed in the page: ${detail}`);
    }
    return reply.result?.value;
  }

  /** Calls a function of page/agent.js, installing the helper first on a new document. */
  async call<T>(name: string, args: object = {}, timeoutMs?: number): Promise<T> {
    const expression = `(function(){var f=window.__fmcp;if(!f||f.v!==${AGENT_VERSION})return "${NEEDS_INSTALL}";return f.call(${forScript(name)},${forScript(args)})})()`;
    let raw: unknown;
    for (let attempt = 0; attempt < 3; attempt++) {
      try {
        raw = await this.evalRaw(expression, timeoutMs);
        if (raw === NEEDS_INSTALL) {
          const installed = await this.evalRaw(AGENT_SOURCE, timeoutMs);
          if (installed !== "ok") throw new ToolError("This page does not allow the helper script the tools rely on, so it cannot be read or driven.");
          raw = await this.evalRaw(expression, timeoutMs);
        }
        break;
      } catch (error) {
        if (attempt < 2 && isTransientContextError(error)) {
          await sleep(80);
          continue;
        }
        throw error;
      }
    }
    if (typeof raw !== "string") throw new Error(`Page helper ${name} returned no result`);
    const parsed = JSON.parse(raw) as unknown;
    if (parsed !== null && typeof parsed === "object" && typeof (parsed as { error?: unknown }).error === "string") {
      const failure = parsed as { error: string; message?: string };
      const hint = HINTS[failure.error] ?? "";
      throw new ToolError([failure.message ?? failure.error, hint].filter(Boolean).join(" "));
    }
    return parsed as T;
  }

  /**
   * Waits for any in-flight main-frame load and lets the page settle until its
   * DOM signature stops changing for `quietMs`, or `maxMs` has passed.
   */
  async settle(maxMs = 1500, quietMs = 200): Promise<void> {
    const started = Date.now();
    let last: string | undefined;
    let lastChange = started;
    for (;;) {
      if (this.loadingMainFrame && Date.now() - started < maxMs) {
        last = undefined;
        lastChange = Date.now();
        await sleep(40);
        continue;
      }
      let now: string;
      try {
        now = (await this.call<{ sig: string }>("signature")).sig;
      } catch (error) {
        if (error instanceof ToolError) throw error;
        now = `unreadable-${Date.now()}`;
      }
      const time = Date.now();
      if (now !== last) {
        last = now;
        lastChange = time;
      }
      if (!this.loadingMainFrame && time - lastChange >= quietMs) return;
      if (time - started >= maxMs) return;
      await sleep(40);
    }
  }

  /** Current address, title and scroll position; also keeps the tab's history up to date. */
  async refresh(): Promise<PageInfo> {
    const info = await this.call<PageInfo>("info");
    this.url = info.url;
    this.title = info.title;
    this.doc = info.doc;
    this.remember(info.url);
    return info;
  }

  /** The page as last seen; compare with a later refresh() to learn whether a new page loaded. */
  mark(): PageMark {
    return { url: this.url, doc: this.doc };
  }

  // ---- Navigation ---------------------------------------------------------

  private remember(url: string): void {
    if (url === this.history[this.historyIndex]) return;
    if (this.historyIndex < 0 && url === "about:blank") return;
    this.history.splice(this.historyIndex + 1);
    this.history.push(url);
    this.historyIndex = this.history.length - 1;
  }

  private async resolveMainFrameId(): Promise<string> {
    try {
      const tree = await this.send<{ frameTree?: { frame?: { id?: string } } }>("Page.getFrameTree");
      const id = tree.frameTree?.frame?.id;
      if (typeof id === "string" && id) {
        this.mainFrameIdCache = id;
        return id;
      }
    } catch {
      // Fall back to cached frame id or targetId.
    }
    return this.mainFrameIdCache ?? this.targetId;
  }

  /** Restores the previous page if Chromium/WebView2 landed on an internal error page after a failed navigation. */
  private async recoverFromErrorPage(): Promise<void> {
    try {
      const href = await this.evalRaw("String(location.href)", 3000);
      if (typeof href !== "string" || !isErrorPageUrl(href)) return;
      const nav = await this.send<{ currentIndex: number; entries: Array<{ id: number; url: string }> }>("Page.getNavigationHistory", {}, 3000);
      const prev = nav.entries?.[nav.currentIndex - 1];
      if (!prev) return;
      await this.waitForNavigation(() => this.send("Page.navigateToHistoryEntry", { entryId: prev.id }, 5000), 5000).catch(() => undefined);
    } catch {
      // Best-effort recovery.
    }
  }

  /** Runs a navigation command and waits for Page.loadEventFired / frameStoppedLoading / navigatedWithinDocument. */
  private async waitForNavigation<T>(
    action: (sessionId: string) => Promise<T>,
    timeoutMs: number,
    shouldWait?: (result: T) => { wait: boolean; frameId?: string }
  ): Promise<T> {
    const sessionId = await this.session();
    const started = Date.now();
    let done = false;
    let resolveDone!: () => void;
    let targetFrameId: string | undefined = this.mainFrameIdCache;
    const stoppedFrames = new Set<string>();
    const waitPromise = new Promise<void>(resolve => {
      resolveDone = () => {
        if (!done) {
          done = true;
          resolve();
        }
      };
    });
    const unsub = this.conn.onEvent(ev => {
      if (ev.sessionId !== sessionId) return;
      if (ev.method === "Page.loadEventFired" || ev.method === "Page.navigatedWithinDocument") {
        resolveDone();
      } else if (ev.method === "Page.frameStoppedLoading" && typeof ev.params.frameId === "string") {
        stoppedFrames.add(ev.params.frameId);
        if (targetFrameId && ev.params.frameId === targetFrameId) resolveDone();
      }
    });
    try {
      const result = await action(sessionId);
      const decision = shouldWait ? shouldWait(result) : { wait: true };
      if (decision.frameId) targetFrameId = decision.frameId;
      if (decision.wait && !done && !(targetFrameId && stoppedFrames.has(targetFrameId))) {
        const remaining = Math.max(0, timeoutMs - (Date.now() - started));
        if (remaining === 0) throw new CdpTimeoutError("Page.navigate", timeoutMs);
        await new Promise<void>((resolve, reject) => {
          const timer = setTimeout(() => reject(new CdpTimeoutError("Page.navigate", timeoutMs)), remaining);
          void waitPromise.then(() => {
            clearTimeout(timer);
            resolve();
          });
        });
      }
      return result;
    } finally {
      unsub();
    }
  }

  private async load(url: string, timeoutMs: number): Promise<void> {
    this.cached = undefined;
    const prevErrSeq = this.docLoadErrorSeq;
    try {
      // Not through send(): a load that fails or runs long needs its own wording.
      const reply = await this.waitForNavigation(
        sessionId => this.conn.send<{ frameId?: string; loaderId?: string; errorText?: string }>("Page.navigate", { url }, { sessionId, timeoutMs }),
        timeoutMs,
        res => ({
          wait: !res.errorText && typeof res.loaderId === "string" && res.loaderId !== "",
          ...(typeof res.frameId === "string" ? { frameId: res.frameId } : {})
        })
      );
      if (reply.errorText) {
        await this.recoverFromErrorPage();
        throw new ToolError(`Could not load ${url}: ${reply.errorText}. The tab still shows its previous page.`);
      }
    } catch (error) {
      if (error instanceof ToolError) throw error;
      if (error instanceof CdpTimeoutError) {
        throw new ToolError(
          `${url} did not finish loading within ${Math.round(timeoutMs / 1000)} s. The tab may still be loading it: call feather_wait_for or feather_snapshot in a moment, or raise timeout_ms.`
        );
      }
      if (error instanceof CdpError && /load failed|navigation failed|invalid url|unsupported|ERR_/i.test(error.message)) {
        const detail = error.message.replace(/^content worker error:\s*/i, "").replace(/^load failed:\s*/i, "");
        await this.recoverFromErrorPage();
        throw new ToolError(`Could not load ${url}: ${detail}. The tab still shows its previous page.`);
      }
      throw this.explain(error);
    }
    await this.settle();
    if (this.docLoadErrorSeq > prevErrSeq) {
      const href = await this.evalRaw("String(location.href)", 3000).catch(() => "");
      if (typeof href === "string" && isErrorPageUrl(href)) {
        await this.recoverFromErrorPage();
        throw new ToolError(`Could not load ${url}: ${this.lastDocLoadError ?? "navigation failed"}. The tab still shows its previous page.`);
      }
    }
  }

  async navigate(url: string, timeoutMs?: number): Promise<PageInfo> {
    await this.load(url, timeoutMs ?? this.cfg.navTimeoutMs);
    return this.refresh();
  }

  async setContent(html: string, timeoutMs?: number): Promise<PageInfo> {
    this.cached = undefined;
    const frameId = await this.resolveMainFrameId();
    await this.send("Page.setDocumentContent", { frameId, html }, timeoutMs ?? this.cfg.navTimeoutMs);
    await this.settle();
    return this.refresh();
  }

  async reload(timeoutMs?: number): Promise<PageInfo> {
    this.cached = undefined;
    const navTimeout = timeoutMs ?? this.cfg.navTimeoutMs;
    try {
      await this.waitForNavigation(
        sessionId => this.conn.send("Page.reload", {}, { sessionId, timeoutMs: navTimeout }),
        navTimeout
      );
    } catch (error) {
      throw this.explain(error);
    }
    await this.settle();
    return this.refresh();
  }

  /** Navigates back or forward using standard CDP history. */
  async travel(step: -1 | 1, timeoutMs?: number): Promise<PageInfo> {
    const navTimeout = timeoutMs ?? this.cfg.navTimeoutMs;
    const nav = await this.send<{ currentIndex: number; entries: Array<{ id: number; url: string; title: string }> }>("Page.getNavigationHistory");
    const entries = nav.entries ?? [];
    const minIndex = entries[0]?.url === "about:blank" && entries.length > 1 ? 1 : 0;
    const targetIndex = nav.currentIndex + step;
    const target = targetIndex >= minIndex && targetIndex < entries.length ? entries[targetIndex] : undefined;
    if (!target) {
      throw new ToolError(step < 0 ? `Tab ${this.id} has no earlier page to go back to.` : `Tab ${this.id} has no later page to go forward to.`);
    }
    this.cached = undefined;
    try {
      await this.waitForNavigation(
        sessionId => this.conn.send("Page.navigateToHistoryEntry", { entryId: target.id }, { sessionId, timeoutMs: navTimeout }),
        navTimeout
      );
    } catch (error) {
      throw this.explain(error);
    }
    await this.settle();
    const info = await this.call<PageInfo>("info");
    this.url = info.url;
    this.title = info.title;
    this.doc = info.doc;
    this.history = entries.slice(minIndex).map(entry => entry.url);
    this.historyIndex = targetIndex - minIndex;
    if (this.historyIndex >= 0 && this.historyIndex < this.history.length) this.history[this.historyIndex] = info.url;
    return info;
  }

  get canGoBack(): boolean {
    return this.historyIndex > 0;
  }

  get canGoForward(): boolean {
    return this.historyIndex >= 0 && this.historyIndex < this.history.length - 1;
  }

  // ---- Reading ------------------------------------------------------------

  /** The page outline. `reuse` serves the previous one when it covers the same part of the page. */
  async outline(selector = "", reuse = false): Promise<Outline> {
    if (reuse && this.cached && this.cached.selector === selector) return this.cached.outline;
    const outline = await this.call<Outline>("snapshot", selector ? { selector } : {});
    this.cached = { selector, outline };
    this.url = outline.url;
    this.title = outline.title;
    this.doc = outline.doc;
    this.remember(outline.url);
    return outline;
  }

  // ---- Pointer and scrolling ----------------------------------------------

  /** Instantly scrolls by (deltaX, deltaY) and yields one frame so hit-testing reflects the new viewport. */
  private async scrollByInstant(deltaX: number, deltaY: number): Promise<void> {
    await this.evalRaw(
      `(function(){try{window.scrollBy({left:${Math.round(deltaX)},top:${Math.round(deltaY)},behavior:"instant"});}catch(e){window.scrollBy(${Math.round(deltaX)},${Math.round(deltaY)});}})()`
    );
    await sleep(30);
  }

  /** Instantly scrolls to absolute coordinates (x, y) and yields one frame. */
  private async scrollToInstant(x: number, y: number): Promise<void> {
    await this.evalRaw(
      `(function(){try{window.scrollTo({left:${Math.round(x)},top:${Math.round(y)},behavior:"instant"});}catch(e){window.scrollTo(${Math.round(x)},${Math.round(y)});}})()`
    );
    await sleep(30);
  }

  /**
   * Finds the target, scrolls it into view, and verifies via a real pointer
   * move whether CDP pointer hit-testing lands on the target (or falls back
   * cleanly to script dispatch if obscured or unsized).
   */
  private async reveal(target: Target): Promise<Revealed> {
    let spot = await this.call<Located>("locate", target);
    if (spot.sized && !spot.inView) {
      const dx = spot.x < 0 || spot.x > spot.viewportWidth ? spot.x - spot.viewportWidth / 2 : 0;
      await this.scrollByInstant(dx, spot.y - spot.viewportHeight / 2);
      spot = await this.call<Located>("locate", { ref: spot.ref });
    }
    if (!spot.sized) return { ...spot, reachable: false, obstacle: "it has no box of its own in the page's layout" };
    if (!spot.inView) return { ...spot, reachable: false, obstacle: "it could not be scrolled into view" };
    // Two moves, so the second is a real movement even if the pointer already rested there.
    await this.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: spot.x + 2, y: spot.y + 2 });
    await this.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: spot.x, y: spot.y });
    const found = await this.call<{ hit: boolean; under?: string }>("probe", { ref: spot.ref });
    if (found.hit) return { ...spot, reachable: true };
    return { ...spot, reachable: false, obstacle: found.under ? `the pointer found <${found.under}> where it should be` : "the pointer found nothing where it should be" };
  }

  /** Presses at a point the pointer has already been moved to by reveal(). */
  private async pointerClick(
    x: number,
    y: number,
    clicks: 1 | 2,
    button: "left" | "right" | "middle" = "left",
    modifiers = 0
  ): Promise<void> {
    const mod = modifiers ? { modifiers } : {};
    for (let count = 1; count <= clicks; count++) {
      await this.send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button, clickCount: count, ...mod }, this.cfg.navTimeoutMs);
      await this.send("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button, clickCount: count, ...mod }, this.cfg.navTimeoutMs);
    }
  }

  async click(target: Target, double = false, options?: { button?: "left" | "right" | "middle"; modifiers?: number }): Promise<ClickResult> {
    this.cached = undefined;
    const spot = await this.reveal(target);
    if (spot.disabled) throw new ToolError(`${spot.desc} is disabled, so clicking it does nothing.`);
    const result: ClickResult = { desc: spot.desc, ref: spot.ref, matches: spot.matches };
    const button = options?.button ?? "left";
    const modifiers = options?.modifiers ?? 0;
    const prevErrSeq = this.docLoadErrorSeq;
    let sent: { doc: string; href?: string } | undefined;
    try {
      if (spot.reachable) {
        await this.pointerClick(spot.x, spot.y, double ? 2 : 1, button, modifiers);
      } else {
        result.fallback = spot.obstacle ?? "the pointer could not reach it";
        sent = await this.call<{ doc: string; href?: string }>("jsClick", { ref: spot.ref, double }, this.cfg.navTimeoutMs);
      }
    } catch (error) {
      throw this.loadFailure(error, `Clicked ${spot.desc}`);
    }
    // Give Chromium/WebView2 a brief beat to start a link/form navigation before settling.
    await sleep(50);
    await this.settle(this.loadingMainFrame ? this.cfg.navTimeoutMs : 1500, 200);
    if (this.docLoadErrorSeq > prevErrSeq) {
      const href = await this.evalRaw("String(location.href)", 3000).catch(() => "");
      if (typeof href === "string" && isErrorPageUrl(href)) {
        await this.recoverFromErrorPage();
        throw new ToolError(
          `Clicked ${spot.desc}, but the page that should have opened could not be loaded: ${this.lastDocLoadError ?? "navigation failed"}. The tab still shows the page it was on.`
        );
      }
    }
    if (sent?.href !== undefined) {
      const now = await this.call<PageInfo>("info");
      if (now.doc === sent.doc && now.url === this.url) result.unopened = sent.href;
    }
    return result;
  }

  /** An input that started a page load which then failed: say so in terms of what was done. */
  private loadFailure(error: unknown, did: string): unknown {
    if (error instanceof CdpError && /load failed|ERR_/i.test(error.message)) {
      const detail = error.message.replace(/^content worker error:\s*/i, "").replace(/^load failed:\s*/i, "");
      return new ToolError(`${did}, but the page that should have opened could not be loaded: ${detail}. The tab still shows the page it was on.`);
    }
    return error;
  }

  async type(target: Target, text: string, clear: boolean, submit: boolean): Promise<TypeResult> {
    this.cached = undefined;
    const spot = await this.reveal(target);
    // Check that it takes text before clicking it: a click on the wrong element could press a button.
    await this.call("prepareInput", { ref: spot.ref, probe: true });
    // A real press puts the caret in the field; where the pointer cannot be trusted, focus() below does.
    if (spot.reachable) await this.pointerClick(spot.x, spot.y, 1);
    const ready = await this.call<{ before: string }>("prepareInput", { ref: spot.ref, clear });
    if (text !== "") await this.send("Input.insertText", { text });
    const done = await this.call<{ ok: boolean; forced: boolean; desc: string }>("finishInput", { ref: spot.ref, expected: ready.before + text });
    if (!done.ok) throw new ToolError(`${spot.desc} did not accept the text: the page rejected or rewrote it. Read the field back with feather_snapshot.`);
    if (submit) {
      await this.key("Enter");
      await sleep(50);
      await this.settle(this.loadingMainFrame ? this.cfg.navTimeoutMs : 1500, 200);
    } else {
      await this.settle();
    }
    return { desc: done.desc, ref: spot.ref, forced: done.forced, matches: spot.matches };
  }

  async selectOption(target: Target, option: string | undefined, index: number | undefined): Promise<string> {
    this.cached = undefined;
    const done = await this.call<{ desc: string }>("selectOption", { ...target, option, index });
    await this.settle();
    return done.desc;
  }

  /** Presses one key (with optional modifiers) in the focused element. */
  async key(combo: string): Promise<string> {
    this.cached = undefined;
    const { stroke, modifiers, display } = parseKey(combo);
    const event: Record<string, unknown> = { key: stroke.key, code: stroke.code, windowsVirtualKeyCode: stroke.vk, modifiers };
    const down: Record<string, unknown> = { ...event, type: "keyDown" };
    if (stroke.text !== undefined) {
      down.text = stroke.text;
      down.unmodifiedText = stroke.text;
    }
    const prevErrSeq = this.docLoadErrorSeq;
    try {
      await this.send("Input.dispatchKeyEvent", down, this.cfg.navTimeoutMs);
      await this.send("Input.dispatchKeyEvent", { ...event, type: "keyUp" });
    } catch (error) {
      throw this.loadFailure(error, `Pressed ${display}`);
    }
    if (this.docLoadErrorSeq > prevErrSeq) {
      const href = await this.evalRaw("String(location.href)", 3000).catch(() => "");
      if (typeof href === "string" && isErrorPageUrl(href)) {
        await this.recoverFromErrorPage();
        throw new ToolError(
          `Pressed ${display}, but the page that should have opened could not be loaded: ${this.lastDocLoadError ?? "navigation failed"}. The tab still shows the page it was on.`
        );
      }
    }
    return display;
  }

  /** Scrolls by screens or to an element. `shown` is set for an element: whether it was confirmed to be in view. */
  async scroll(how: { target?: Target; direction?: "up" | "down" | "top" | "bottom"; pages?: number }): Promise<{ info: PageInfo; shown?: boolean; desc?: string }> {
    this.cached = undefined;
    let shown: boolean | undefined;
    let desc: string | undefined;
    if (how.target) {
      const spot = await this.reveal(how.target);
      if (!spot.sized) throw new ToolError(`${spot.desc} has no box in the page's layout, so there is nothing to scroll to.`);
      shown = spot.reachable;
      desc = spot.desc;
    } else {
      const info = await this.call<PageInfo>("info");
      const page = Math.max(100, Math.round(info.viewportHeight * 0.85)) * (how.pages ?? 1);
      const direction = how.direction ?? "down";
      if (direction === "top") await this.scrollToInstant(info.scrollX, 0);
      else if (direction === "bottom") await this.scrollToInstant(info.scrollX, Math.max(0, info.scrollHeight));
      else await this.scrollByInstant(0, direction === "up" ? -page : page);
    }
    // Scrolling often triggers lazy loading; give it a moment.
    await this.settle(800, 150);
    return { info: await this.refresh(), shown, desc };
  }

  // ---- Waiting and scripting ----------------------------------------------

  async waitFor(what: { text?: string; textGone?: string; selector?: string }, timeoutMs: number, signal: AbortSignal): Promise<boolean> {
    this.cached = undefined;
    const deadline = Date.now() + timeoutMs;
    const idle = what.text === undefined && what.textGone === undefined && what.selector === undefined;
    for (;;) {
      if (signal.aborted) throw new ToolError("The wait was cancelled.");
      if (idle) await this.call("signature");
      else if ((await this.call<{ found: boolean }>("waitCheck", what)).found) return true;
      if (Date.now() >= deadline) return idle;
      await sleep(Math.min(100, Math.max(0, deadline - Date.now())));
    }
  }

  async evaluate(code: string, timeoutMs: number, signal: AbortSignal): Promise<EncodedValue> {
    this.cached = undefined;
    let outcome = await this.call<EvalOutcome>("evaluate", { code });
    const deadline = Date.now() + timeoutMs;
    while (outcome.pending !== undefined) {
      const id = outcome.pending;
      if (signal.aborted || Date.now() >= deadline) {
        await this.call("abandon", { id }).catch(() => undefined);
        throw new ToolError(
          signal.aborted
            ? "The evaluation was cancelled."
            : `The code returned a promise that did not settle within ${Math.round(timeoutMs / 1000)} s. Raise timeout_ms, or start the work and read its result with a second call.`
        );
      }
      await sleep(40);
      outcome = await this.call<EvalOutcome>("settled", { id });
    }
    if (outcome.thrown !== undefined) throw new ToolError(`The code threw: ${outcome.thrown}`);
    return outcome.value ?? { t: "undefined" };
  }

  async hover(target: Target): Promise<HoverResult> {
    this.cached = undefined;
    const spot = await this.reveal(target);
    // reveal() already moved the real CDP pointer over the target when it is sized & in view,
    // which updates CSS :hover. Also fire JS mouse/pointer hover events so JS menus & tooltips
    // respond reliably even when script geometry disagrees with paint.
    await this.call("jsHover", { ref: spot.ref });
    await this.settle(400, 120);
    return {
      desc: spot.desc,
      ref: spot.ref,
      reachable: spot.reachable,
      ...(spot.reachable ? {} : { fallback: spot.obstacle ?? "the pointer could not reach it" }),
      ...(spot.matches !== undefined ? { matches: spot.matches } : {})
    };
  }

  async drag(source: Target, destination: Target): Promise<DragResult> {
    this.cached = undefined;
    const src = await this.reveal(source);
    const dst = await this.call<Located>("locate", destination);
    if (!dst.sized) throw new ToolError(`${dst.desc} has no box in the page's layout, so nothing can be dropped on it.`);
    const canRealDrag = src.reachable && dst.inView;
    let fallback: string | undefined;
    if (canRealDrag) {
      await this.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: src.x, y: src.y });
      await this.send("Input.dispatchMouseEvent", { type: "mousePressed", x: src.x, y: src.y, button: "left", clickCount: 1 });
      const steps = 4;
      for (let i = 1; i <= steps; i++) {
        const t = i / steps;
        await this.send("Input.dispatchMouseEvent", {
          type: "mouseMoved",
          x: src.x + (dst.x - src.x) * t,
          y: src.y + (dst.y - src.y) * t,
          button: "left",
          buttons: 1
        });
      }
      await this.send("Input.dispatchMouseEvent", { type: "mouseReleased", x: dst.x, y: dst.y, button: "left", clickCount: 1 });
      // Also dispatch HTML5 drag-and-drop DataTransfer events so draggable drop zones respond.
      await this.call("jsDrag", { sourceRef: src.ref, targetRef: dst.ref, syntheticPointer: false });
    } else {
      fallback = !src.reachable
        ? (src.obstacle ?? "the pointer could not reach the source element")
        : "source and destination were not both in the viewport at the same time";
      await this.call("jsDrag", { sourceRef: src.ref, targetRef: dst.ref, syntheticPointer: true });
    }
    await this.settle(600, 150);
    return { sourceDesc: src.desc, targetDesc: dst.desc, sourceRef: src.ref, targetRef: dst.ref, ...(fallback ? { fallback } : {}) };
  }

  async resize(options: { width?: number | undefined; height?: number | undefined; deviceScaleFactor?: number | undefined; reset?: boolean | undefined }): Promise<ResizeResult> {
    this.cached = undefined;
    if (options.reset) {
      await this.send("Emulation.clearDeviceMetricsOverride");
      this.customViewport = undefined;
      await this.settle(300, 80);
      const info = await this.refresh();
      return { width: info.viewportWidth || 1024, height: info.viewportHeight || 768, deviceScaleFactor: 1, reset: true };
    }
    const width = options.width;
    const height = options.height;
    if (width === undefined || height === undefined) {
      throw new ToolError("Give both width and height (or set reset=true to restore the default 1024x768 viewport).");
    }
    const deviceScaleFactor = options.deviceScaleFactor ?? 1;
    await this.send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor, mobile: false });
    this.customViewport = { width, height, deviceScaleFactor };
    await this.settle(300, 80);
    const info = await this.refresh();
    return { width: info.viewportWidth || width, height: info.viewportHeight || height, deviceScaleFactor, reset: false };
  }

  async uploadFile(target: Target, paths: string[]): Promise<UploadFileResult> {
    this.cached = undefined;
    if (paths.length === 0) throw new ToolError("Give at least one file path to attach.");
    const validated: Array<{ filePath: string; name: string; mimeType: string; lastModified: number; size: number }> = [];
    let totalBytes = 0;
    for (const filePath of paths) {
      if (!path.isAbsolute(filePath)) {
        throw new ToolError(`File paths must be absolute; "${filePath}" is relative.`);
      }
      let stat;
      try {
        stat = statSync(filePath);
      } catch {
        throw new ToolError(`File does not exist or cannot be read: ${filePath}`);
      }
      if (!stat.isFile()) {
        throw new ToolError(`Not a regular file: ${filePath}`);
      }
      if (stat.size > MAX_UPLOAD_FILE_BYTES) {
        throw new ToolError(`${path.basename(filePath)} is ${(stat.size / 1048576).toFixed(1)} MB, exceeding the 8 MB per-file upload limit.`);
      }
      totalBytes += stat.size;
      if (totalBytes > MAX_UPLOAD_TOTAL_BYTES) {
        throw new ToolError(`Total upload size exceeds the 16 MB per-call limit.`);
      }
      validated.push({
        filePath,
        name: path.basename(filePath),
        mimeType: mimeFromPath(filePath),
        lastModified: Math.round(stat.mtimeMs),
        size: stat.size
      });
    }

    const ctrl = await this.call<{
      ref: string;
      tag: string;
      type: string;
      desc: string;
      disabled: boolean;
      multiple: boolean;
    }>("describeControl", target);
    if (ctrl.tag !== "input" || ctrl.type !== "file") {
      throw new ToolError(`${ctrl.desc} is not an <input type="file"> element. ${HINTS.not_file_input}`);
    }
    if (ctrl.disabled) {
      throw new ToolError(`${ctrl.desc} is disabled.`);
    }
    if (validated.length > 1 && !ctrl.multiple) {
      throw new ToolError(`${ctrl.desc} accepts only one file (missing multiple attribute). ${HINTS.single_file_only}`);
    }

    // Prefer standard CDP DOM.setFileInputFiles, falling back cleanly to agent.js if rejected (e.g. cross-frame handle).
    let usedCdp = false;
    try {
      const resolved = await this.send<{ result?: { objectId?: string } }>("Runtime.evaluate", {
        expression: `window.__fmcp && window.__fmcp.byRef && window.__fmcp.byRef[${forScript(ctrl.ref)}]`,
        returnByValue: false
      });
      const objectId = resolved.result?.objectId;
      if (objectId) {
        try {
          await this.send("DOM.setFileInputFiles", { files: paths, objectId });
          usedCdp = true;
        } finally {
          await this.send("Runtime.releaseObject", { objectId }).catch(() => undefined);
        }
      }
    } catch {
      // Fall back cleanly to agent.js setFiles.
      usedCdp = false;
    }

    if (usedCdp) {
      await this.settle(500, 120);
      const names = validated.map(item => item.name);
      return { desc: ctrl.desc, ref: ctrl.ref, names, count: names.length, totalBytes };
    }

    const files = validated.map(item => ({
      name: item.name,
      mimeType: item.mimeType,
      lastModified: item.lastModified,
      base64: readFileSync(item.filePath).toString("base64")
    }));
    const done = await this.call<{ count: number; names: string[]; desc: string; ref: string }>("setFiles", {
      target: { ref: ctrl.ref },
      files
    });
    await this.settle(500, 120);
    return { desc: done.desc, ref: done.ref, names: done.names, count: done.count, totalBytes };
  }

  async fillForm(fields: FillField[], submit: boolean): Promise<FillFieldOutcome[]> {
    this.cached = undefined;
    const outcomes: FillFieldOutcome[] = [];
    let lastTextRef: string | undefined;
    for (const field of fields) {
      const target: Target = field.ref !== undefined ? { ref: field.ref } : field.selector !== undefined ? { selector: field.selector } : { label: field.label as string };
      const info = await this.call<{
        ref: string;
        kind: string;
        tag: string;
        type: string;
        desc: string;
        checked: boolean;
        disabled: boolean;
        multiple: boolean;
      }>("describeControl", target);
      if (info.disabled) throw new ToolError(`${info.desc} is disabled.`);

      if (info.tag === "input" && info.type === "file") {
        const list = typeof field.value === "string" ? [field.value] : Array.isArray(field.value) ? field.value : undefined;
        if (!list) throw new ToolError(`${info.desc} is a file input: pass a file path string or array of file paths.`);
        const uploaded = await this.uploadFile({ ref: info.ref }, list);
        outcomes.push({ desc: uploaded.desc, ref: uploaded.ref, action: "uploaded", detail: uploaded.names.join(", ") });
      } else if (info.kind === "checkbox" || info.kind === "radio" || info.kind === "switch") {
        const want = parseBoolValue(field.value, info.desc);
        const res = await this.call<{ checked: boolean; desc: string }>("setChecked", { ref: info.ref, checked: want });
        outcomes.push({ desc: res.desc, ref: info.ref, action: res.checked ? "checked" : "unchecked" });
      } else if (info.tag === "select") {
        if (typeof field.value !== "string") throw new ToolError(`${info.desc} is a <select> list: pass the option text or value as a string.`);
        const desc = await this.selectOption({ ref: info.ref }, field.value, undefined);
        outcomes.push({ desc, ref: info.ref, action: "selected" });
      } else {
        if (typeof field.value !== "string") throw new ToolError(`${info.desc} expects text as a string.`);
        const typed = await this.type({ ref: info.ref }, field.value, true, false);
        lastTextRef = typed.ref;
        outcomes.push({ desc: typed.desc, ref: typed.ref, action: "typed", ...(typed.forced ? { detail: "set directly" } : {}) });
      }
    }
    if (submit) {
      if (lastTextRef !== undefined) {
        await this.call("prepareInput", { ref: lastTextRef, clear: false });
      }
      await this.key("Enter");
    }
    await this.settle();
    return outcomes;
  }

  // ---- Console, network, dialogs, extra headers ---------------------------

  async consoleMessages(clear = false): Promise<ConsoleEntry[]> {
    await this.session();
    const entries = [...this.eventConsole];
    if (clear) this.eventConsole = [];
    return entries;
  }

  async networkRequests(clear = false): Promise<NetworkEntry[]> {
    await this.session();
    const entries: NetworkEntry[] = [];
    for (const reqId of this.eventNetworkOrder) {
      const rec = this.eventNetwork.get(reqId);
      if (!rec) continue;
      const { cdpRequestId: _c, startTs: _s, requestHeaders: _rh, responseHeaders: _sh, bodyPreview: _bp, ...summary } = rec;
      entries.push(summary);
    }
    if (clear) {
      this.eventNetwork.clear();
      this.eventNetworkOrder = [];
    }
    return entries;
  }

  async networkRequest(id: number): Promise<NetworkEntryDetail | undefined> {
    await this.session();
    for (const rec of this.eventNetwork.values()) {
      if (rec.id !== id) continue;
      let bodyPreview = rec.bodyPreview;
      if (bodyPreview === undefined) {
        try {
          const body = await this.send<{ body?: string; base64Encoded?: boolean }>("Network.getResponseBody", { requestId: rec.cdpRequestId });
          if (typeof body.body === "string" && !body.base64Encoded) bodyPreview = body.body;
        } catch {
          // Response body unavailable for this request.
        }
      }
      const { cdpRequestId: _c, startTs: _s, ...detail } = rec;
      return { ...detail, ...(bodyPreview !== undefined ? { bodyPreview } : {}) };
    }
    return undefined;
  }

  async handleDialog(options: { accept?: boolean | undefined; promptText?: string | undefined; clear?: boolean | undefined }): Promise<DialogEntry[]> {
    await this.session();
    if (options.accept !== undefined) {
      this.dialogPolicy = {
        accept: options.accept,
        ...(options.accept && options.promptText !== undefined ? { promptText: options.promptText } : {})
      };
      // If a dialog is currently open right now, answer it immediately with the new policy.
      if (this.pendingDialog && !this.pendingDialog.recorded) {
        const open = this.pendingDialog;
        const accept = open.kind === "alert" ? true : this.dialogPolicy.accept;
        const promptText = open.kind === "prompt" && accept ? (this.dialogPolicy.promptText ?? open.defaultValue ?? "") : undefined;
        const params: Record<string, unknown> = { accept };
        if (promptText !== undefined) params.promptText = promptText;
        await this.send("Page.handleJavaScriptDialog", params).catch(() => undefined);
        this.recordDialog(open, accept, promptText);
      }
    }
    const entries = [...this.eventDialogs];
    if (options.clear) this.eventDialogs = [];
    return entries;
  }

  async setExtraHeaders(headers: Record<string, string>): Promise<void> {
    for (const [k, v] of Object.entries(headers)) {
      if (!k.trim()) throw new ToolError("Header names must not be empty.");
      if (/[\r\n\0]/.test(k) || /[\r\n\0]/.test(v)) {
        throw new ToolError(`Header "${k}" contains forbidden CR, LF, or NUL characters.`);
      }
    }
    await this.send("Network.setExtraHTTPHeaders", { headers });
  }

  // ---- PDF, cookies, mocking, emulation -----------------------------------

  async printToPdf(options: PdfOptions = {}): Promise<Buffer> {
    const params: Record<string, unknown> = {};
    if (options.landscape !== undefined) params.landscape = options.landscape;
    if (options.printBackground !== undefined) params.printBackground = options.printBackground;
    if (options.scale !== undefined) params.scale = options.scale;
    if (options.paperWidth !== undefined) params.paperWidth = options.paperWidth;
    if (options.paperHeight !== undefined) params.paperHeight = options.paperHeight;
    if (options.marginTop !== undefined) params.marginTop = options.marginTop;
    if (options.marginBottom !== undefined) params.marginBottom = options.marginBottom;
    if (options.marginLeft !== undefined) params.marginLeft = options.marginLeft;
    if (options.marginRight !== undefined) params.marginRight = options.marginRight;
    if (options.pageRanges !== undefined) params.pageRanges = options.pageRanges;
    const reply = await this.send<{ data: string }>("Page.printToPDF", params, this.cfg.navTimeoutMs);
    return Buffer.from(reply.data, "base64");
  }

  async setCookie(spec: CookieSpec): Promise<void> {
    const params: Record<string, unknown> = { name: spec.name, value: spec.value };
    if (spec.url !== undefined) params.url = spec.url;
    if (spec.domain !== undefined) params.domain = spec.domain;
    if (spec.path !== undefined) params.path = spec.path;
    if (spec.secure !== undefined) params.secure = spec.secure;
    if (spec.httpOnly !== undefined) params.httpOnly = spec.httpOnly;
    if (spec.sameSite !== undefined) params.sameSite = spec.sameSite;
    if (spec.expires !== undefined) params.expires = spec.expires;
    const reply = await this.send<{ success?: boolean }>("Network.setCookie", params);
    if (reply.success === false) {
      throw new ToolError("Feather rejected the cookie. Check that url or domain is valid and flags (such as secure with SameSite=None) are compatible.");
    }
  }

  async deleteCookies(filter: { name: string; url?: string | undefined; domain?: string | undefined; path?: string | undefined }): Promise<void> {
    const params: Record<string, unknown> = { name: filter.name };
    if (filter.url !== undefined) params.url = filter.url;
    if (filter.domain !== undefined) params.domain = filter.domain;
    if (filter.path !== undefined) params.path = filter.path;
    await this.send("Network.deleteCookies", params);
  }

  async mockNetwork(rules: NetworkMockRule[]): Promise<void> {
    for (const rule of rules) {
      if (rule.headers) {
        for (const [k, v] of Object.entries(rule.headers)) {
          if (!k.trim()) throw new ToolError("Header names must not be empty.");
          if (/[\r\n\0]/.test(k) || /[\r\n\0]/.test(v)) {
            throw new ToolError(`Header "${k}" contains forbidden CR, LF, or NUL characters.`);
          }
        }
      }
    }
    this.mockRules = [...rules];
    if (rules.length === 0) {
      await this.send("Fetch.disable");
      return;
    }
    await this.send("Fetch.enable", {
      patterns: rules.map(rule => ({ urlPattern: rule.urlPattern }))
    });
  }

  async emulate(options: EmulateOptions): Promise<string[]> {
    const applied: string[] = [];
    if (options.media !== undefined || options.colorScheme !== undefined || options.reducedMotion !== undefined) {
      if (options.media !== undefined) this.emulatedMedia = options.media;
      if (options.colorScheme !== undefined) this.emulatedColorScheme = options.colorScheme || undefined;
      if (options.reducedMotion !== undefined) this.emulatedReducedMotion = options.reducedMotion || undefined;
      const params: Record<string, unknown> = {};
      if (options.media !== undefined) params.media = this.emulatedMedia ?? "";
      if (options.colorScheme !== undefined || options.reducedMotion !== undefined) {
        const features: Array<{ name: string; value: string }> = [];
        if (this.emulatedColorScheme) features.push({ name: "prefers-color-scheme", value: this.emulatedColorScheme });
        if (this.emulatedReducedMotion) features.push({ name: "prefers-reduced-motion", value: this.emulatedReducedMotion });
        params.features = features;
      }
      await this.send("Emulation.setEmulatedMedia", params);
      if (options.media !== undefined) applied.push(`media=${options.media || "default"}`);
      if (options.colorScheme !== undefined) applied.push(`color_scheme=${options.colorScheme || "default"}`);
      if (options.reducedMotion !== undefined) applied.push(`reduced_motion=${options.reducedMotion || "default"}`);
    }

    if (options.userAgent !== undefined || options.acceptLanguage !== undefined || options.platform !== undefined) {
      if (options.userAgent !== undefined) this.emulatedUserAgent = options.userAgent;
      const params: Record<string, unknown> = { userAgent: this.emulatedUserAgent };
      if (options.acceptLanguage !== undefined) params.acceptLanguage = options.acceptLanguage;
      if (options.platform !== undefined) params.platform = options.platform;
      await this.send("Emulation.setUserAgentOverride", params);
      if (options.userAgent !== undefined) applied.push(`user_agent=${options.userAgent || "default"}`);
      if (options.acceptLanguage !== undefined) applied.push(`accept_language=${options.acceptLanguage || "default"}`);
      if (options.platform !== undefined) applied.push(`platform=${options.platform || "default"}`);
    }

    if (options.timezone !== undefined) {
      await this.send("Emulation.setTimezoneOverride", { timezoneId: options.timezone });
      applied.push(`timezone=${options.timezone || "default"}`);
    }

    if (options.locale !== undefined) {
      await this.send("Emulation.setLocaleOverride", { locale: options.locale });
      applied.push(`locale=${options.locale || "default"}`);
    }

    if (options.clearGeolocation) {
      await this.send("Emulation.clearGeolocationOverride");
      applied.push("geolocation=cleared");
    } else if (options.latitude !== undefined && options.longitude !== undefined) {
      // Grant geolocation permission so headless Chromium/WebView2 does not reject getCurrentPosition.
      let origin: string | undefined;
      try {
        const parsed = new URL(this.url);
        if (parsed.protocol === "http:" || parsed.protocol === "https:") origin = parsed.origin;
      } catch {
        // Non-HTTP URL.
      }
      await this.conn
        .send("Browser.grantPermissions", { permissions: ["geolocation"], ...(origin ? { origin } : {}) })
        .catch(() => this.conn.send("Browser.grantPermissions", { permissions: ["geolocation"] }).catch(() => undefined));
      const geoParams: Record<string, unknown> = { latitude: options.latitude, longitude: options.longitude };
      if (options.accuracy !== undefined) geoParams.accuracy = options.accuracy;
      await this.send("Emulation.setGeolocationOverride", geoParams);
      applied.push(`geolocation=(${options.latitude}, ${options.longitude})`);
    }

    if (options.javascriptDisabled !== undefined) {
      await this.send("Emulation.setScriptExecutionDisabled", { value: options.javascriptDisabled });
      applied.push(`javascript_disabled=${options.javascriptDisabled}`);
    }

    if (options.cacheDisabled !== undefined) {
      await this.send("Network.setCacheDisabled", { cacheDisabled: options.cacheDisabled });
      applied.push(`cache_disabled=${options.cacheDisabled}`);
    }

    return applied;
  }

  // ---- Screenshots --------------------------------------------------------

  private async capture(): Promise<Buffer> {
    const shot = await this.send<{ data: string }>("Page.captureScreenshot", { format: "png" }, this.cfg.navTimeoutMs);
    return Buffer.from(shot.data, "base64");
  }

  async screenshot(fullPage: boolean): Promise<Screenshot> {
    const info = await this.call<PageInfo>("info");
    let png: Buffer;
    let cutFrom: number | undefined;
    if (fullPage && info.scrollHeight > info.viewportHeight) {
      const height = Math.min(info.scrollHeight, MAX_FULL_PAGE_HEIGHT);
      if (height < info.scrollHeight) cutFrom = info.scrollHeight;
      const dsf = this.customViewport?.deviceScaleFactor ?? 1;
      await this.scrollToInstant(0, 0);
      await this.send("Emulation.setDeviceMetricsOverride", { width: info.viewportWidth, height, deviceScaleFactor: dsf, mobile: false });
      try {
        png = await this.capture();
      } finally {
        if (this.customViewport) {
          await this.send("Emulation.setDeviceMetricsOverride", {
            width: this.customViewport.width,
            height: this.customViewport.height,
            deviceScaleFactor: this.customViewport.deviceScaleFactor,
            mobile: false
          }).catch(() => undefined);
        } else {
          await this.send("Emulation.clearDeviceMetricsOverride").catch(() => undefined);
        }
        await this.scrollToInstant(info.scrollX, info.scrollY).catch(() => undefined);
      }
    } else {
      png = await this.capture();
    }
    // PNG stores width and height as big-endian integers at bytes 16 and 20.
    const valid = png.length > 24 && png.readUInt32BE(0) === 0x89504e47;
    return { png, width: valid ? png.readUInt32BE(16) : 0, height: valid ? png.readUInt32BE(20) : 0, cutFrom };
  }
}
