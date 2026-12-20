/**
 * Owns the Feather process: finds the Feather executable, starts it headless
 * with its own engine, keeps the list of tabs, and makes sure nothing is left
 * running.
 *
 * Each server process gets a private Feather with a private profile folder,
 * so several agents can browse at once without sharing cookies or racing on
 * profile files, and nothing here ever touches the user's own Feather window.
 */
import { type ChildProcess, execFile, spawn, spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { CdpConnection } from "./cdp.js";
import { type Config, RELEASES_URL, SERVER_NAME } from "./config.js";
import { Tab, ToolError } from "./tab.js";

/** Feather's own limit on open CDP targets. */
const MAX_TABS = 64;

interface TargetInfo {
  targetId: string;
  type: string;
  title: string;
  url: string;
}

/** Written while a Feather is running, so a later server can clean up if this one dies without doing so. */
interface RunRecord {
  serverPid: number;
  featherPid: number;
  /** The browser's DevTools address. Its random path names this one Feather, which a process id alone does not. */
  wsUrl?: string;
  dataDir: string;
  temporary: boolean;
}

interface Running {
  proc: ChildProcess;
  pid: number;
  conn: CdpConnection;
  exe: string;
  wsUrl: string;
  dataDir: string;
  temporary: boolean;
  recordPath: string;
  product: string;
  startedAt: number;
}

export interface MemoryReport {
  totalBytes: number;
  browserBytes: number;
  tabBytes: number;
  processes: number;
}

export interface EngineStatus {
  running: boolean;
  /** Path of feather.exe, or why it cannot be found. */
  executable: string;
  executableFound: boolean;
  pid?: number;
  product?: string;
  cdpEndpoint?: string;
  profileDir?: string;
  temporaryProfile?: boolean;
  uptimeSeconds?: number;
  memory?: MemoryReport;
  tabs: Array<{ id: string; title: string; url: string; active: boolean }>;
}

function isAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "EPERM";
  }
}

function psWorkingSets(): Promise<Map<number, number>> {
  return new Promise(resolve => {
    const sizes = new Map<number, number>();
    execFile("ps", ["-eo", "pid=,rss="], { timeout: 8000, maxBuffer: 8 * 1024 * 1024 }, (error, stdout) => {
      if (!error) {
        for (const line of stdout.split(/\r?\n/)) {
          const match = /^\s*(\d+)\s+(\d+)\s*$/.exec(line);
          if (!match) continue;
          const pid = Number(match[1]);
          const kilobytes = Number(match[2]);
          if (Number.isInteger(pid) && Number.isFinite(kilobytes)) sizes.set(pid, kilobytes * 1024);
        }
      }
      resolve(sizes);
    });
  });
}

/** Resident / working-set size in bytes per process id. */
function workingSets(): Promise<Map<number, number>> {
  if (process.platform === "win32") {
    return new Promise(resolve => {
      const sizes = new Map<number, number>();
      execFile("tasklist", ["/FO", "CSV", "/NH"], { windowsHide: true, timeout: 8000, maxBuffer: 8 * 1024 * 1024 }, (error, stdout) => {
        if (!error) {
          for (const line of stdout.split(/\r?\n/)) {
            // "feather.exe","15516","Console","1","26,088 K"
            const cells = line.split('","');
            const pid = Number(cells[1]);
            const kilobytes = Number((cells[4] ?? "").replace(/\D/g, ""));
            if (Number.isInteger(pid) && Number.isFinite(kilobytes)) sizes.set(pid, kilobytes * 1024);
          }
        }
        resolve(sizes);
      });
    });
  }
  if (process.platform === "linux") {
    const sizes = new Map<number, number>();
    try {
      for (const entry of readdirSync("/proc")) {
        if (!/^\d+$/.test(entry)) continue;
        const pid = Number(entry);
        try {
          const rollup = readFileSync(`/proc/${entry}/smaps_rollup`, "utf8");
          const rss = /^Rss:\s+(\d+)\s+kB/m.exec(rollup);
          if (rss?.[1]) {
            const kb = Number(rss[1]);
            if (Number.isFinite(kb)) sizes.set(pid, kb * 1024);
          }
        } catch {
          // Process exited or belongs to another user.
        }
      }
    } catch {
      // /proc unavailable; fall through to ps.
    }
    if (sizes.size > 0) return Promise.resolve(sizes);
  }
  return psWorkingSets();
}

function isFeatherProcess(pid: number): boolean {
  if (process.platform === "win32") {
    const listed = spawnSync("tasklist", ["/FI", `PID eq ${pid}`, "/FO", "CSV", "/NH"], { encoding: "utf8", windowsHide: true, timeout: 8000 });
    return typeof listed.stdout === "string" && /^"feather\.exe"/im.test(listed.stdout);
  }
  if (process.platform === "linux") {
    try {
      const comm = readFileSync(`/proc/${pid}/comm`, "utf8").trim();
      return comm === "feather";
    } catch {
      // Fall back to ps below.
    }
  }
  const listed = spawnSync("ps", ["-p", String(pid), "-o", "comm="], { encoding: "utf8", timeout: 5000 });
  const comm = typeof listed.stdout === "string" ? listed.stdout.trim() : "";
  return comm !== "" && path.basename(comm) === "feather";
}

function killTreeSync(pid: number): void {
  if (process.platform === "win32") {
    spawnSync("taskkill", ["/PID", String(pid), "/T", "/F"], { windowsHide: true, timeout: 8000, stdio: "ignore" });
  } else {
    // Feather is spawned detached on POSIX so `-pid` terminates its entire process group (broker + workers).
    try {
      process.kill(-pid, "SIGKILL");
    } catch {
      // Group already gone or not a process group leader.
    }
    try {
      process.kill(pid, "SIGKILL");
    } catch {
      // Already gone.
    }
  }
}

function removeDir(dir: string): boolean {
  try {
    rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
    return !existsSync(dir);
  } catch {
    return false;
  }
}

/** Where the Feather executable is, or a ToolError that says how to fix its absence. */
export function findFeather(cfg: Config): string {
  const isWin = process.platform === "win32";
  const binName = isWin ? "feather.exe" : "feather";
  if (cfg.featherBin) {
    if (existsSync(cfg.featherBin)) return cfg.featherBin;
    throw new ToolError(`FEATHER_BIN is set to ${cfg.featherBin}, but no file is there. Point it at ${binName}, or unset it to use the installed Feather.`);
  }
  const candidates: string[] = [];
  const add = (base: string | undefined, ...rest: string[]): void => {
    if (base) candidates.push(path.join(base, ...rest));
  };
  // Prefer a locally built Feather binary when running from a feather-browser source checkout.
  const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
  if (existsSync(path.join(repoRoot, "Cargo.toml"))) {
    add(repoRoot, "target", "release", binName);
    add(repoRoot, "target", "debug", binName);
  }
  const home = os.homedir();
  if (isWin) {
    add(process.env.LOCALAPPDATA, "Programs", "Feather", binName);
    add(process.env.ProgramFiles, "Feather", binName);
    add(process.env["ProgramFiles(x86)"], "Feather", binName);
  } else if (process.platform === "darwin") {
    candidates.push("/Applications/Feather.app/Contents/MacOS/feather");
    add("/opt/homebrew/bin", binName);
    add("/usr/local/bin", binName);
    add(home, ".local", "bin", binName);
  } else {
    add("/usr/local/bin", binName);
    add("/usr/bin", binName);
    add(home, ".local", "bin", binName);
    add(home, ".cargo", "bin", binName);
  }
  for (const dir of (process.env.PATH ?? "").split(path.delimiter)) add(dir || undefined, binName);
  for (const candidate of candidates) if (existsSync(candidate)) return candidate;
  const installHint = isWin
    ? `Install it from ${RELEASES_URL} (FeatherSetup.exe installs per user, no admin rights needed)`
    : `Install it from ${RELEASES_URL} or build from source`;
  throw new ToolError(
    `Feather is not installed or could not be found on this system, so there is no browser to drive. ${installHint}, or set FEATHER_BIN to the full path of ${binName}.`
  );
}

export class Engine {
  private running: Running | undefined;
  private starting: Promise<Running> | undefined;
  private stopping = false;
  private readonly tabs = new Map<string, Tab>();
  private nextTabNumber = 1;
  private activeId: string | undefined;
  private readonly notices: string[] = [];
  private queue: Promise<unknown> = Promise.resolve();
  private stderrTail = "";

  constructor(private readonly cfg: Config) {}

  /** Runs one piece of browser work at a time, in arrival order. */
  exclusive<T>(work: () => Promise<T>): Promise<T> {
    const run = this.queue.then(work, work);
    this.queue = run.catch(() => undefined);
    return run;
  }

  /** Things the model should hear about once, e.g. that Feather had to be restarted. */
  takeNotices(): string[] {
    return this.notices.splice(0);
  }

  get isRunning(): boolean {
    return this.running !== undefined;
  }

  // ---- Starting and stopping ------------------------------------------------

  private get runDir(): string {
    return path.join(this.cfg.dataRoot, "running");
  }

  private get sessionsDir(): string {
    return path.join(this.cfg.dataRoot, "sessions");
  }

  /**
   * Cleans up after servers that died without stopping their Feather.
   *
   * A leftover Feather is found by the DevTools address its server recorded,
   * not by process id: Windows reuses ids, and the person's own Feather window
   * is a feather.exe too. Only a browser that answers at that address is shut
   * down.
   */
  private async reapStale(): Promise<void> {
    let names: string[];
    try {
      names = readdirSync(this.runDir).filter(name => name.endsWith(".json"));
    } catch {
      return;
    }
    for (const name of names) {
      const recordPath = path.join(this.runDir, name);
      let record: RunRecord;
      try {
        record = JSON.parse(readFileSync(recordPath, "utf8")) as RunRecord;
      } catch {
        rmSync(recordPath, { force: true });
        continue;
      }
      if (isAlive(record.serverPid)) continue;
      if (typeof record.wsUrl === "string" && /^ws:\/\/127\.0\.0\.1:\d+\//.test(record.wsUrl)) {
        try {
          const orphan = await CdpConnection.connect(record.wsUrl, 1500, 3000);
          await orphan.send("Browser.close").catch(() => undefined);
          orphan.close();
          // It answered at its own address, so this process id is that Feather: make sure it goes.
          for (let waited = 0; waited < 3000 && isAlive(record.featherPid); waited += 100) await new Promise(resolve => setTimeout(resolve, 100));
          if (record.featherPid > 0 && isAlive(record.featherPid) && isFeatherProcess(record.featherPid)) killTreeSync(record.featherPid);
        } catch {
          // Nothing answers there: that Feather is already gone.
        }
      }
      let cleared = true;
      if (record.temporary && typeof record.dataDir === "string") {
        // Only ever delete inside this server's own sessions folder.
        const inside = path.relative(this.sessionsDir, record.dataDir);
        if (inside !== "" && !inside.startsWith("..") && !path.isAbsolute(inside)) cleared = removeDir(record.dataDir);
      }
      if (cleared) rmSync(recordPath, { force: true });
    }
  }

  async ensureStarted(): Promise<Running> {
    if (this.running) return this.running;
    this.starting ??= this.launch().finally(() => {
      this.starting = undefined;
    });
    return this.starting;
  }

  private async launch(): Promise<Running> {
    const exe = findFeather(this.cfg);
    await this.reapStale();

    const runId = `${process.pid}-${randomBytes(4).toString("hex")}`;
    const temporary = this.cfg.profileDir === undefined;
    const dataDir = this.cfg.profileDir ?? path.join(this.sessionsDir, runId);
    const recordPath = path.join(this.runDir, `${runId}.json`);
    mkdirSync(dataDir, { recursive: true });
    mkdirSync(this.runDir, { recursive: true });
    const record: RunRecord = { serverPid: process.pid, featherPid: 0, dataDir, temporary };
    writeFileSync(recordPath, JSON.stringify(record));

    this.stderrTail = "";
    this.stopping = false;
    const args = ["--engine", "feather", "--headless", "--remote-debugging-port", "0"];
    if (process.platform !== "win32" && process.env.FEATHER_NO_SANDBOX === "1") {
      args.push("--no-sandbox");
    }
    const proc = spawn(exe, args, {
      env: { ...process.env, FEATHER_DATA_DIR: dataDir },
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
      ...(process.platform !== "win32" ? { detached: true } : {})
    });

    const discard = (): void => {
      if (proc.pid !== undefined && proc.exitCode === null) killTreeSync(proc.pid);
      rmSync(recordPath, { force: true });
      if (temporary) removeDir(dataDir);
    };

    let wsUrl: string;
    try {
      wsUrl = await new Promise<string>((resolve, reject) => {
        let settled = false;
        let output = "";
        const timer = setTimeout(() => {
          if (settled) return;
          settled = true;
          reject(new ToolError(`Feather (${exe}) started but did not open its DevTools port within ${Math.round(this.cfg.launchTimeoutMs / 1000)} s.${this.diagnostics()}`));
        }, this.cfg.launchTimeoutMs);
        const inspect = (chunk: Buffer): void => {
          // Keep reading after the endpoint line so the pipes never fill.
          if (settled) return;
          if (output.length < 16_384) output += chunk.toString();
          const found = /DevTools listening on (ws:\/\/\S+)/.exec(output);
          if (found?.[1]) {
            settled = true;
            clearTimeout(timer);
            resolve(found[1]);
          }
        };
        proc.stdout?.on("data", inspect);
        proc.stderr?.on("data", (chunk: Buffer) => {
          this.stderrTail = (this.stderrTail + chunk.toString()).slice(-2000);
          inspect(chunk);
        });
        proc.once("error", error => {
          if (settled) return;
          settled = true;
          clearTimeout(timer);
          reject(new ToolError(`Could not start Feather at ${exe}: ${error.message}`));
        });
        proc.once("exit", code => {
          if (settled) return;
          settled = true;
          clearTimeout(timer);
          const pair = process.platform === "win32" ? "feather.exe with feather-viewer.exe beside it" : "feather with feather-viewer beside it";
          reject(
            new ToolError(
              `Feather (${exe}) exited while starting (code ${code ?? "unknown"}).${this.diagnostics()} This server needs a Feather build with its own engine: ${pair}.`
            )
          );
        });
      });
    } catch (error) {
      discard();
      throw error;
    }

    let conn: CdpConnection;
    let product = "Feather";
    try {
      conn = await CdpConnection.connect(wsUrl, 10_000, this.cfg.commandTimeoutMs);
      const version = await conn.send<{ product?: string }>("Browser.getVersion");
      if (version.product) product = version.product;
    } catch (error) {
      discard();
      throw new ToolError(`Feather started but its DevTools endpoint did not respond: ${error instanceof Error ? error.message : String(error)}`);
    }

    const pid = proc.pid ?? 0;
    record.featherPid = pid;
    record.wsUrl = wsUrl;
    writeFileSync(recordPath, JSON.stringify(record));

    const running: Running = { proc, pid, conn, exe, wsUrl, dataDir, temporary, recordPath, product, startedAt: Date.now() };
    this.running = running;
    this.tabs.clear();
    this.activeId = undefined;
    proc.removeAllListeners("exit");
    proc.once("exit", code => this.onExit(running, code));
    conn.onClose(() => {
      // The socket only closes on its own when Feather is going away.
      if (this.running === running && !this.stopping && proc.exitCode === null) killTreeSync(pid);
    });
    await this.syncTabs();
    return running;
  }

  private diagnostics(): string {
    const tail = this.stderrTail.trim();
    return tail ? ` Feather said: ${tail.slice(-600)}` : "";
  }

  private onExit(run: Running, code: number | null): void {
    if (this.running !== run) return;
    this.running = undefined;
    for (const tab of this.tabs.values()) tab.dispose();
    this.tabs.clear();
    this.activeId = undefined;
    run.conn.close();
    rmSync(run.recordPath, { force: true });
    if (run.temporary) removeDir(run.dataDir);
    if (!this.stopping) {
      this.notices.push(
        `Note: Feather exited unexpectedly (code ${code ?? "unknown"}) and was started again, so the tabs that were open before are gone.${this.diagnostics()}`
      );
    }
  }

  /** Stops Feather. Returns false when it was not running. */
  async stop(): Promise<boolean> {
    if (this.starting) await this.starting.catch(() => undefined);
    const run = this.running;
    if (!run) return false;
    this.stopping = true;
    const exited = new Promise<void>(resolve => {
      if (run.proc.exitCode !== null) resolve();
      else run.proc.once("exit", () => resolve());
    });
    // Browser.close lets Feather save its profile and release its sandboxed workers itself.
    await run.conn.send("Browser.close", {}, { timeoutMs: 2000 }).catch(() => undefined);
    const closedCleanly = await Promise.race([exited.then(() => true), new Promise<boolean>(resolve => setTimeout(() => resolve(false), 3000))]);
    if (!closedCleanly) {
      killTreeSync(run.pid);
      await Promise.race([exited, new Promise<void>(resolve => setTimeout(resolve, 2000))]);
    }
    if (this.running === run) this.onExit(run, run.proc.exitCode);
    return true;
  }

  /** Last-resort synchronous cleanup for process exit. */
  killNow(): void {
    const run = this.running;
    if (!run) return;
    this.stopping = true;
    this.running = undefined;
    if (run.proc.exitCode === null) killTreeSync(run.pid);
    try {
      rmSync(run.recordPath, { force: true });
      if (run.temporary) removeDir(run.dataDir);
    } catch {
      // The next server to start will clean up.
    }
  }

  // ---- Tabs -----------------------------------------------------------------

  private adopt(run: Running, target: TargetInfo): Tab {
    const tab = new Tab(`t${this.nextTabNumber++}`, target.targetId, run.conn, this.cfg);
    tab.url = target.url || "about:blank";
    tab.title = target.title;
    this.tabs.set(tab.id, tab);
    return tab;
  }

  /** Brings the tab list in line with the browser. Returns tabs that appeared without being asked for. */
  async syncTabs(): Promise<Tab[]> {
    const run = this.running;
    if (!run) return [];
    const { targetInfos } = await run.conn.send<{ targetInfos: TargetInfo[] }>("Target.getTargets");
    const pages = targetInfos.filter(target => target.type === "page");
    const live = new Map(pages.map(page => [page.targetId, page]));
    for (const [id, tab] of this.tabs) {
      const page = live.get(tab.targetId);
      if (!page) {
        tab.dispose();
        this.tabs.delete(id);
        if (this.activeId === id) this.activeId = undefined;
      } else {
        tab.url = page.url || "about:blank";
        tab.title = page.title;
        live.delete(tab.targetId);
      }
    }
    return [...live.values()].map(page => this.adopt(run, page));
  }

  private describeTabs(): string {
    const ids = [...this.tabs.keys()];
    return ids.length ? ids.join(", ") : "none";
  }

  /** The tab a tool should act on: the named one, else the active one, else a new one. */
  async tab(id?: string): Promise<Tab> {
    await this.ensureStarted();
    if (id !== undefined) {
      const named = this.tabs.get(id);
      if (!named) throw new ToolError(`There is no tab ${id}. Open tabs: ${this.describeTabs()}. Call feather_list_tabs to see them, or leave tab_id out to use the active tab.`);
      return named;
    }
    const active = this.activeId === undefined ? undefined : this.tabs.get(this.activeId);
    const tab = active ?? [...this.tabs.values()].at(-1) ?? (await this.openTab());
    this.activeId = tab.id;
    return tab;
  }

  /** Opens a blank tab and makes it the active one. */
  async openTab(): Promise<Tab> {
    const run = await this.ensureStarted();
    if (this.tabs.size >= MAX_TABS) {
      throw new ToolError(`Feather allows at most ${MAX_TABS} tabs and all are in use. Close some with feather_close_tab first.`);
    }
    const created = await run.conn.send<{ targetId: string }>("Target.createTarget", { url: "about:blank" });
    const tab = this.adopt(run, { targetId: created.targetId, type: "page", title: "", url: "about:blank" });
    this.activeId = tab.id;
    return tab;
  }

  async closeTab(id: string): Promise<void> {
    const run = await this.ensureStarted();
    const tab = this.tabs.get(id);
    if (!tab) throw new ToolError(`There is no tab ${id}. Open tabs: ${this.describeTabs()}.`);
    await run.conn.send("Target.closeTarget", { targetId: tab.targetId });
    tab.dispose();
    this.tabs.delete(id);
    if (this.activeId === id) this.activeId = [...this.tabs.keys()].at(-1);
  }

  async selectTab(id: string): Promise<Tab> {
    await this.ensureStarted();
    const tab = this.tabs.get(id);
    if (!tab) throw new ToolError(`There is no tab ${id}. Open tabs: ${this.describeTabs()}.`);
    this.activeId = id;
    return tab;
  }

  listTabs(): Array<{ id: string; title: string; url: string; active: boolean }> {
    // Before any tab has been used, the one a call without tab_id would pick counts as active.
    const activeId = this.activeId !== undefined && this.tabs.has(this.activeId) ? this.activeId : [...this.tabs.keys()].at(-1);
    return [...this.tabs.values()].map(tab => ({ id: tab.id, title: tab.title, url: tab.url, active: tab.id === activeId }));
  }

  // ---- Browser-wide ---------------------------------------------------------

  /** Sends a browser-level (not tab-level) CDP command. */
  async browserCommand<T>(method: string, params: object = {}): Promise<T> {
    const run = await this.ensureStarted();
    return run.conn.send<T>(method, params);
  }

  async status(): Promise<EngineStatus> {
    let executable: string;
    let executableFound = true;
    try {
      executable = findFeather(this.cfg);
    } catch (error) {
      executable = error instanceof Error ? error.message : String(error);
      executableFound = false;
    }
    const run = this.running;
    if (!run) return { running: false, executable, executableFound, tabs: [] };
    await this.syncTabs();
    const status: EngineStatus = {
      running: true,
      executable: run.exe,
      executableFound: true,
      pid: run.pid,
      product: run.product,
      cdpEndpoint: run.wsUrl,
      profileDir: run.dataDir,
      temporaryProfile: run.temporary,
      uptimeSeconds: Math.round((Date.now() - run.startedAt) / 1000),
      tabs: this.listTabs()
    };
    try {
      const { processInfo } = await run.conn.send<{ processInfo: Array<{ type: string; id: number }> }>("SystemInfo.getProcessInfo");
      const sizes = await workingSets();
      let browserBytes = 0;
      let tabBytes = 0;
      let counted = 0;
      for (const info of processInfo) {
        const size = sizes.get(info.id);
        if (size === undefined) continue;
        counted++;
        if (info.type === "browser") browserBytes += size;
        else tabBytes += size;
      }
      if (counted > 0) status.memory = { totalBytes: browserBytes + tabBytes, browserBytes, tabBytes, processes: counted };
    } catch (error) {
      console.error(`${SERVER_NAME}: memory figures unavailable: ${error instanceof Error ? error.message : String(error)}`);
    }
    return status;
  }
}
