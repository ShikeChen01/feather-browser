/**
 * One browser tab: everything the tools do to a page goes through here.
 *
 * Three facts about Feather's engine shape this file:
 *  - A command returns when its work is done (Page.navigate answers after the
 *    page has loaded), so there are no load events to wait for.
 *  - Page timers and finished network requests are only processed while a
 *    command runs. `settle` therefore keeps sending a cheap command until the
 *    page stops changing.
 *  - Rendering and pointer hit-testing use the engine's native scroll offset,
 *    which only wheel input moves; script scrolling changes what the page's
 *    own JavaScript reports and nothing else. So all scrolling here is wheel
 *    input, and `syncScroll` re-aligns the two before anything is measured.
 */
import { readFileSync } from "node:fs";

import { CdpClosedError, CdpConnection, CdpError, CdpTimeoutError } from "./cdp.js";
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

const HINTS: Record<string, string> = {
  unknown_ref: "Refs come from the page outline: call feather_snapshot and use a ref from it.",
  stale_ref: "The page changed since that outline: call feather_snapshot for current refs.",
  no_match: "Call feather_snapshot to see what is on the page.",
  no_target: "",
  invalid_selector: "",
  not_editable: "Use feather_click for buttons and links, feather_select_option for drop-down lists.",
  not_select: "Use feather_click for checkboxes, radio buttons and custom drop-downs.",
  no_option: ""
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
  enter: { key: "Enter", code: "Enter", vk: 13 },
  return: { key: "Enter", code: "Enter", vk: 13 },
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

export class Tab {
  private sessionId: string | undefined;
  private history: string[] = [];
  private historyIndex = -1;
  private cached: { selector: string; outline: Outline } | undefined;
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

  // ---- Talking to the page ------------------------------------------------

  /** The tab's CDP session, attached on first use. */
  private async session(): Promise<string> {
    if (!this.sessionId) {
      const attached = await this.conn.send<{ sessionId: string }>("Target.attachToTarget", {
        targetId: this.targetId,
        flatten: true
      });
      this.sessionId = attached.sessionId;
    }
    return this.sessionId;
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
    if (error instanceof CdpError && /worker crashed/i.test(error.message)) {
      return new ToolError(
        `The page in tab ${this.id} crashed Feather's content process. Close the tab with feather_close_tab and open the page again with feather_new_tab; if it crashes again, this page is beyond what the engine can render.`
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
    let raw = await this.evalRaw(expression, timeoutMs);
    if (raw === NEEDS_INSTALL) {
      const installed = await this.evalRaw(AGENT_SOURCE, timeoutMs);
      if (installed !== "ok") throw new ToolError("This page does not allow the helper script the tools rely on, so it cannot be read or driven.");
      raw = await this.evalRaw(expression, timeoutMs);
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
   * Lets the page run its timers and take delivery of finished requests until
   * it stops changing for `quietMs`, or `maxMs` has passed.
   */
  async settle(maxMs = 1500, quietMs = 200): Promise<void> {
    const started = Date.now();
    let last: string | undefined;
    let lastChange = started;
    for (;;) {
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
      if (time - lastChange >= quietMs || time - started >= maxMs) return;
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

  private async load(url: string, timeoutMs: number): Promise<void> {
    this.cached = undefined;
    try {
      // Not through send(): a load that fails or runs long needs its own wording.
      const sessionId = await this.session();
      await this.conn.send("Page.navigate", { url }, { sessionId, timeoutMs });
    } catch (error) {
      if (error instanceof CdpTimeoutError) {
        throw new ToolError(
          `${url} did not finish loading within ${Math.round(timeoutMs / 1000)} s. The tab may still be loading it: call feather_wait_for or feather_snapshot in a moment, or raise timeout_ms.`
        );
      }
      if (error instanceof CdpError && /load failed|navigation failed|invalid url|unsupported/i.test(error.message)) {
        const detail = error.message.replace(/^content worker error:\s*/i, "").replace(/^load failed:\s*/i, "");
        throw new ToolError(`Could not load ${url}: ${detail}. The tab still shows its previous page.`);
      }
      throw this.explain(error);
    }
    await this.settle();
  }

  async navigate(url: string, timeoutMs?: number): Promise<PageInfo> {
    await this.load(url, timeoutMs ?? this.cfg.navTimeoutMs);
    return this.refresh();
  }

  async reload(timeoutMs?: number): Promise<PageInfo> {
    this.cached = undefined;
    await this.send("Page.reload", {}, timeoutMs ?? this.cfg.navTimeoutMs);
    await this.settle();
    return this.refresh();
  }

  /** Feather has no history navigation over CDP, so the tab replays its own list of visited addresses. */
  async travel(step: -1 | 1, timeoutMs?: number): Promise<PageInfo> {
    const index = this.historyIndex + step;
    const url = this.history[index];
    if (url === undefined) {
      throw new ToolError(step < 0 ? `Tab ${this.id} has no earlier page to go back to.` : `Tab ${this.id} has no later page to go forward to.`);
    }
    await this.load(url, timeoutMs ?? this.cfg.navTimeoutMs);
    this.historyIndex = index;
    const info = await this.call<PageInfo>("info");
    this.url = info.url;
    this.title = info.title;
    this.doc = info.doc;
    // A redirect may land elsewhere; keep the list's entry honest without cutting the forward pages.
    this.history[index] = info.url;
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

  private async wheel(deltaX: number, deltaY: number): Promise<void> {
    await this.send("Input.dispatchMouseEvent", { type: "mouseWheel", x: 400, y: 300, deltaX, deltaY });
  }

  /** Aligns script-visible scroll with the native one: a wheel step forth and back does it. */
  private async syncScroll(): Promise<void> {
    await this.wheel(0, 1);
    await this.wheel(0, -1);
  }

  /**
   * Finds the target, scrolls it into view, and asks the engine whether a real
   * pointer would land on it.
   *
   * The position comes from script geometry, which Feather computes without
   * images and which can therefore be off from what is painted. So before
   * anything is pressed, the pointer is moved there and the page reports which
   * element the engine's own hit test found. Only a confirmed target gets a
   * real press; anything else is clicked from script, on exactly that element.
   */
  private async reveal(target: Target): Promise<Revealed> {
    await this.syncScroll();
    let spot = await this.call<Located>("locate", target);
    if (spot.sized && !spot.inView) {
      const dx = spot.x < 0 || spot.x > spot.viewportWidth ? spot.x - spot.viewportWidth / 2 : 0;
      await this.wheel(dx, spot.y - spot.viewportHeight / 2);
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
  private async pointerClick(x: number, y: number, clicks: 1 | 2): Promise<void> {
    for (let count = 1; count <= clicks; count++) {
      // A click can start a page load, which the engine finishes before it answers.
      await this.send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", clickCount: count }, this.cfg.navTimeoutMs);
      await this.send("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button: "left", clickCount: count }, this.cfg.navTimeoutMs);
    }
  }

  async click(target: Target, double = false): Promise<ClickResult> {
    this.cached = undefined;
    const spot = await this.reveal(target);
    if (spot.disabled) throw new ToolError(`${spot.desc} is disabled, so clicking it does nothing.`);
    const result: ClickResult = { desc: spot.desc, ref: spot.ref, matches: spot.matches };
    let sent: { doc: string; href?: string } | undefined;
    try {
      if (spot.reachable) {
        await this.pointerClick(spot.x, spot.y, double ? 2 : 1);
      } else {
        result.fallback = spot.obstacle ?? "the pointer could not reach it";
        sent = await this.call<{ doc: string; href?: string }>("jsClick", { ref: spot.ref, double }, this.cfg.navTimeoutMs);
      }
    } catch (error) {
      throw this.loadFailure(error, `Clicked ${spot.desc}`);
    }
    await this.settle();
    if (sent?.href !== undefined) {
      // A real press reports a page that fails to load; a script click does not. Notice it here instead.
      const now = await this.call<PageInfo>("info");
      if (now.doc === sent.doc && now.url === this.url) result.unopened = sent.href;
    }
    return result;
  }

  /** An input that started a page load which then failed: say so in terms of what was done. */
  private loadFailure(error: unknown, did: string): unknown {
    if (error instanceof CdpError && /load failed/i.test(error.message)) {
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
    if (submit) await this.key("Enter");
    await this.settle();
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
    // Enter may submit a form, and the engine loads the next page before it answers.
    const down: Record<string, unknown> = { ...event, type: "keyDown" };
    if (stroke.text !== undefined) down.text = stroke.text;
    try {
      await this.send("Input.dispatchKeyEvent", down, this.cfg.navTimeoutMs);
      await this.send("Input.dispatchKeyEvent", { ...event, type: "keyUp" });
    } catch (error) {
      throw this.loadFailure(error, `Pressed ${display}`);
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
      await this.syncScroll();
      const info = await this.call<PageInfo>("info");
      const page = Math.max(100, Math.round(info.viewportHeight * 0.85)) * (how.pages ?? 1);
      const direction = how.direction ?? "down";
      if (direction === "top") await this.wheel(0, -10_000_000);
      else if (direction === "bottom") await this.wheel(0, 10_000_000);
      else await this.wheel(0, direction === "up" ? -page : page);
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

  // ---- Screenshots --------------------------------------------------------

  private async capture(): Promise<Buffer> {
    const shot = await this.send<{ data: string }>("Page.captureScreenshot", { format: "png" }, this.cfg.navTimeoutMs);
    return Buffer.from(shot.data, "base64");
  }

  async screenshot(fullPage: boolean): Promise<Screenshot> {
    // One round trip first, so pending timers have painted what they were going to paint.
    await this.syncScroll();
    const info = await this.call<PageInfo>("info");
    let png: Buffer;
    let cutFrom: number | undefined;
    if (fullPage && info.scrollHeight > info.viewportHeight) {
      const height = Math.min(info.scrollHeight, MAX_FULL_PAGE_HEIGHT);
      if (height < info.scrollHeight) cutFrom = info.scrollHeight;
      await this.wheel(0, -10_000_000);
      await this.send("Emulation.setDeviceMetricsOverride", { width: info.viewportWidth, height, deviceScaleFactor: 1, mobile: false });
      try {
        png = await this.capture();
      } finally {
        await this.send("Emulation.clearDeviceMetricsOverride").catch(() => undefined);
        await this.wheel(0, info.scrollY).catch(() => undefined);
      }
    } else {
      png = await this.capture();
    }
    // PNG stores width and height as big-endian integers at bytes 16 and 20.
    const valid = png.length > 24 && png.readUInt32BE(0) === 0x89504e47;
    return { png, width: valid ? png.readUInt32BE(16) : 0, height: valid ? png.readUInt32BE(20) : 0, cutFrom };
  }
}
