/**
 * Owns the Feather Browser (v1.5.2) process: finds the Feather executable,
 * starts it headless (memory-tuned WebView2 on Windows, memory-tuned Chromium
 * on Linux/macOS), keeps the list of tabs, accounts for full process-tree RAM,
 * and makes sure nothing is left running.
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

import { CdpConnection, CdpError } from "./cdp.js";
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
  knownChildPids: Set<number>;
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

/** Internal UI, extension, and DevTools URLs that are never browsable agent tabs. */
const INTERNAL_TARGET_URL_RE = /^(?:chrome-extension|edge-extension|extension|devtools|chrome-devtools|chrome-untrusted|feather):/i;

function isBrowsablePageTarget(target: TargetInfo): boolean {
  if (target.type !== "page") return false;
  const url = (target.url ?? "").trim();
  if (url !== "" && INTERNAL_TARGET_URL_RE.test(url)) return false;
  return true;
}

function httpOriginFromWs(wsUrl: string): string | undefined {
  try {
    const parsed = new URL(wsUrl);
    if (parsed.protocol !== "ws:" && parsed.protocol !== "wss:") return undefined;
    return `${parsed.protocol === "wss:" ? "https:" : "http:"}//${parsed.host}`;
  } catch {
    return undefined;
  }
}

async function fetchJson<T>(url: string, method = "GET", timeoutMs = 2500): Promise<T> {
  const response = await fetch(url, { method, signal: AbortSignal.timeout(timeoutMs) });
  if (!response.ok) throw new Error(`HTTP ${response.status} from ${url}`);
  return (await response.json()) as T;
}

async function discoverWsFromHttp(httpOrigin: string): Promise<string | undefined> {
  try {
    const info = await fetchJson<{ webSocketDebuggerUrl?: string }>(`${httpOrigin}/json/version`, "GET", 1500);
    if (typeof info.webSocketDebuggerUrl === "string" && /^ws:\/\/\S+/.test(info.webSocketDebuggerUrl)) {
      return info.webSocketDebuggerUrl;
    }
  } catch {
    // Endpoint not ready yet.
  }
  return undefined;
}

async function discoverWsFromActivePort(dataDir: string): Promise<string | undefined> {
  const candidates = [
    path.join(dataDir, "DevToolsActivePort"),
    path.join(dataDir, "profile", "DevToolsActivePort"),
    path.join(dataDir, "EBWebView", "DevToolsActivePort"),
    path.join(dataDir, "profile", "EBWebView", "DevToolsActivePort")
  ];
  for (const filePath of candidates) {
    let raw: string;
    try {
      raw = readFileSync(filePath, "utf8");
    } catch {
      continue;
    }
    const lines = raw.split(/\r?\n/).map(line => line.trim()).filter(Boolean);
    const port = Number(lines[0]);
    if (!Number.isInteger(port) || port < 1 || port > 65535) continue;
    const viaHttp = await discoverWsFromHttp(`http://127.0.0.1:${port}`);
    if (viaHttp) return viaHttp;
    if (lines[1]?.startsWith("/")) {
      return `ws://127.0.0.1:${port}${lines[1]}`;
    }
  }
  return undefined;
}

export interface BrowserCookie {
  name: string;
  value: string;
  domain: string;
  path: string;
  secure: boolean;
  httpOnly: boolean;
  expires?: number;
  sameSite?: "Strict" | "Lax" | "None";
}

export interface StorageState {
  cookies: Array<{
    name: string;
    value: string;
    domain: string;
    path: string;
    expires: number;
    httpOnly: boolean;
    secure: boolean;
    sameSite: "Strict" | "Lax" | "None";
  }>;
  origins: Array<{
    origin: string;
    localStorage: Array<{ name: string; value: string }>;
  }>;
}

interface ProcessTable {
  sizes: Map<number, number>;
  children: Map<number, number[]>;
}

function addChild(children: Map<number, number[]>, ppid: number, pid: number): void {
  if (!Number.isInteger(ppid) || ppid <= 0 || !Number.isInteger(pid) || pid <= 0 || ppid === pid) return;
  let list = children.get(ppid);
  if (!list) {
    list = [];
    children.set(ppid, list);
  }
  if (!list.includes(pid)) list.push(pid);
}

function descendantPids(rootPid: number, children: Map<number, number[]>): Set<number> {
  const visited = new Set<number>();
  if (!Number.isInteger(rootPid) || rootPid <= 0) return visited;
  const queue: number[] = [rootPid];
  visited.add(rootPid);
  while (queue.length > 0) {
    const current = queue.shift() as number;
    const kids = children.get(current);
    if (!kids) continue;
    for (const child of kids) {
      if (!visited.has(child)) {
        visited.add(child);
        queue.push(child);
      }
    }
  }
  return visited;
}

function psProcessTable(): Promise<ProcessTable> {
  return new Promise(resolve => {
    const sizes = new Map<number, number>();
    const children = new Map<number, number[]>();
    execFile("ps", ["-eo", "pid=,ppid=,rss="], { timeout: 8000, maxBuffer: 8 * 1024 * 1024 }, (error, stdout) => {
      if (!error) {
        for (const line of stdout.split(/\r?\n/)) {
          const match = /^\s*(\d+)\s+(\d+)\s+(\d+)\s*$/.exec(line);
          if (!match) continue;
          const pid = Number(match[1]);
          const ppid = Number(match[2]);
          const kilobytes = Number(match[3]);
          if (Number.isInteger(pid) && Number.isFinite(kilobytes)) sizes.set(pid, kilobytes * 1024);
          if (Number.isInteger(pid) && Number.isInteger(ppid)) addChild(children, ppid, pid);
        }
      }
      resolve({ sizes, children });
    });
  });
}

function tasklistWorkingSets(): Promise<Map<number, number>> {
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

function windowsProcessTable(): Promise<ProcessTable> {
  return new Promise(resolve => {
    const sizes = new Map<number, number>();
    const children = new Map<number, number[]>();
    const script = "Get-CimInstance Win32_Process | ForEach-Object { '' + $_.ProcessId + ',' + $_.ParentProcessId + ',' + $_.WorkingSetSize }";
    execFile(
      "powershell.exe",
      ["-NoProfile", "-NonInteractive", "-Command", script],
      { windowsHide: true, timeout: 8000, maxBuffer: 8 * 1024 * 1024 },
      (error, stdout) => {
        if (!error) {
          for (const line of stdout.split(/\r?\n/)) {
            const parts = line.trim().split(",");
            if (parts.length !== 3) continue;
            const pid = Number(parts[0]);
            const ppid = Number(parts[1]);
            const bytes = Number(parts[2]);
            if (Number.isInteger(pid) && Number.isFinite(bytes)) sizes.set(pid, bytes);
            if (Number.isInteger(pid) && Number.isInteger(ppid)) addChild(children, ppid, pid);
          }
        }
        if (sizes.size > 0) {
          resolve({ sizes, children });
          return;
        }
        // Fallback if PowerShell/CIM is restricted: tasklist still provides working-set sizes for CDP PIDs.
        void tasklistWorkingSets().then(fallbackSizes => resolve({ sizes: fallbackSizes, children }));
      }
    );
  });
}

function linuxProcessTable(): ProcessTable {
  const sizes = new Map<number, number>();
  const children = new Map<number, number[]>();
  try {
    for (const entry of readdirSync("/proc")) {
      if (!/^\d+$/.test(entry)) continue;
      const pid = Number(entry);
      // Proportional size: shared memory is split between the processes sharing it,
      // so the sum is right. Resident size (the fallback) counts it once per process.
      try {
        const rollup = readFileSync(`/proc/${entry}/smaps_rollup`, "utf8");
        const pss = /^Pss:\s+(\d+)\s+kB/m.exec(rollup);
        if (pss?.[1]) {
          const kb = Number(pss[1]);
          if (Number.isFinite(kb)) sizes.set(pid, kb * 1024);
        }
      } catch {
        try {
          const status = readFileSync(`/proc/${entry}/status`, "utf8");
          const rss = /^VmRSS:\s+(\d+)\s+kB/m.exec(status);
          if (rss?.[1]) {
            const kb = Number(rss[1]);
            if (Number.isFinite(kb)) sizes.set(pid, kb * 1024);
          }
        } catch {
          // Process exited or belongs to another user.
        }
      }
      // Parent-child links via /proc/<pid>/task/*/children.
      try {
        for (const tid of readdirSync(`/proc/${entry}/task`)) {
          if (!/^\d+$/.test(tid)) continue;
          try {
            const kidsRaw = readFileSync(`/proc/${entry}/task/${tid}/children`, "utf8").trim();
            if (!kidsRaw) continue;
            for (const token of kidsRaw.split(/\s+/)) {
              const childPid = Number(token);
              if (Number.isInteger(childPid)) addChild(children, pid, childPid);
            }
          } catch {
            // Task exited or children file unavailable on this kernel.
          }
        }
      } catch {
        // Ignore task listing failures.
      }
      // Also record PPID from /proc/<pid>/stat so child links work even without /proc/<pid>/task/*/children.
      try {
        const stat = readFileSync(`/proc/${entry}/stat`, "utf8");
        const closeParen = stat.lastIndexOf(")");
        if (closeParen !== -1) {
          const fields = stat.slice(closeParen + 2).split(/\s+/);
          const ppid = Number(fields[1]);
          if (Number.isInteger(ppid)) addChild(children, ppid, pid);
        }
      } catch {
        // Process exited.
      }
    }
  } catch {
    // /proc unavailable; caller falls back to ps.
  }
  return { sizes, children };
}

/** Memory in bytes (proportional on Linux, resident / working set elsewhere) and parent-child tree for all visible processes. */
function processTable(): Promise<ProcessTable> {
  if (process.platform === "win32") return windowsProcessTable();
  if (process.platform === "linux") {
    const table = linuxProcessTable();
    if (table.sizes.size > 0) return Promise.resolve(table);
  }
  return psProcessTable();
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
    // Feather is spawned detached on POSIX so `-pid` terminates its entire process group (host + browser children).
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
    rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 150 });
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
    : `Download it from ${RELEASES_URL} and copy the ${binName} program to ${path.join(home, ".local", "bin")}, or build from source`;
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
      if (typeof record.wsUrl === "string" && /^ws:\/\/(?:127\.0\.0\.1|localhost|\[::1\]):\d+\//.test(record.wsUrl)) {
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
    const args = ["--headless", "--remote-debugging-port", "0", "--data-dir", dataDir];
    if (process.platform !== "win32") {
      // Tabs here belong to the agent, which closes them itself.
      args.push("--discard-after-secs", "0");
      if (this.cfg.noSandbox) args.push("--no-sandbox");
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
        let discoveredHttpOrigin: string | undefined;
        let polling = false;
        const finish = (cb: () => void): void => {
          if (settled) return;
          settled = true;
          clearTimeout(timer);
          clearInterval(poller);
          cb();
        };
        const timer = setTimeout(() => {
          finish(() =>
            reject(
              new ToolError(
                `Feather (${exe}) started but did not open its DevTools port within ${Math.round(this.cfg.launchTimeoutMs / 1000)} s.${this.diagnostics()}`
              )
            )
          );
        }, this.cfg.launchTimeoutMs);
        const poller = setInterval(() => {
          if (settled || polling) return;
          polling = true;
          void (async () => {
            try {
              const found = discoveredHttpOrigin
                ? await discoverWsFromHttp(discoveredHttpOrigin)
                : await discoverWsFromActivePort(dataDir);
              if (found) finish(() => resolve(found));
            } finally {
              polling = false;
            }
          })();
        }, 250);
        const inspect = (chunk: Buffer): void => {
          // Keep reading after the endpoint line so the pipes never fill.
          if (settled) return;
          if (output.length < 16_384) output += chunk.toString();
          const found = /DevTools listening on (ws:\/\/\S+)/.exec(output)?.[1];
          if (found) {
            finish(() => resolve(found));
            return;
          }
          if (!discoveredHttpOrigin) {
            const httpMatch = /(?:HTTP discovery at|listening on)\s+(http:\/\/[^\s/]+:\d+)/i.exec(output);
            if (httpMatch?.[1]) {
              discoveredHttpOrigin = httpMatch[1];
              void discoverWsFromHttp(discoveredHttpOrigin).then(foundWs => {
                if (foundWs) finish(() => resolve(foundWs));
              });
            }
          }
        };
        proc.stdout?.on("data", inspect);
        proc.stderr?.on("data", (chunk: Buffer) => {
          this.stderrTail = (this.stderrTail + chunk.toString()).slice(-2000);
          inspect(chunk);
        });
        proc.once("error", error => {
          finish(() => reject(new ToolError(`Could not start Feather at ${exe}: ${error.message}`)));
        });
        proc.once("exit", code => {
          const runtimeHint =
            process.platform === "win32"
              ? "Ensure Feather Browser v1.5.2+ and Microsoft Edge WebView2 Runtime are installed."
              : "Ensure Feather Browser v1.5.2+ and a Chromium-based browser runtime are installed.";
          finish(() =>
            reject(new ToolError(`Feather (${exe}) exited while starting (code ${code ?? "unknown"}).${this.diagnostics()} ${runtimeHint}`))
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

    const running: Running = {
      proc,
      pid,
      conn,
      exe,
      wsUrl,
      dataDir,
      temporary,
      recordPath,
      product,
      startedAt: Date.now(),
      knownChildPids: new Set()
    };
    this.running = running;
    this.tabs.clear();
    this.activeId = undefined;
    // Snapshot initial CDP child PIDs (e.g. msedgewebview2.exe / chromium) so shutdown can ensure no orphans hold profile locks.
    void conn
      .send<{ processInfo?: Array<{ id: number }> }>("SystemInfo.getProcessInfo", {}, { timeoutMs: 3000 })
      .then(info => {
        for (const p of info.processInfo ?? []) {
          if (Number.isInteger(p.id) && p.id > 0 && p.id !== pid) running.knownChildPids.add(p.id);
        }
      })
      .catch(() => undefined);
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
    // Capture current CDP child PIDs before closing so we can verify WebView2/Chromium children exit too.
    const preCloseInfo = await run.conn
      .send<{ processInfo?: Array<{ id: number }> }>("SystemInfo.getProcessInfo", {}, { timeoutMs: 800 })
      .catch(() => ({ processInfo: undefined }));
    for (const p of preCloseInfo.processInfo ?? []) {
      if (Number.isInteger(p.id) && p.id > 0 && p.id !== run.pid) run.knownChildPids.add(p.id);
    }
    const exited = new Promise<void>(resolve => {
      if (run.proc.exitCode !== null) resolve();
      else run.proc.once("exit", () => resolve());
    });
    // Browser.close lets Feather save its profile and cleanly shut down WebView2/Chromium children.
    await run.conn.send("Browser.close", {}, { timeoutMs: 2000 }).catch(() => undefined);
    const closedCleanly = await Promise.race([exited.then(() => true), new Promise<boolean>(resolve => setTimeout(() => resolve(false), 3000))]);
    if (!closedCleanly) {
      killTreeSync(run.pid);
      await Promise.race([exited, new Promise<void>(resolve => setTimeout(resolve, 2000))]);
    }
    // Wait briefly for WebView2/Chromium child processes to exit and release profile file handles; force-kill any stragglers.
    if (run.knownChildPids.size > 0) {
      for (let waited = 0; waited < 1500; waited += 100) {
        const alive = [...run.knownChildPids].filter(isAlive);
        if (alive.length === 0) break;
        await new Promise(resolve => setTimeout(resolve, 100));
      }
      for (const childPid of run.knownChildPids) {
        if (isAlive(childPid)) killTreeSync(childPid);
      }
    }
    if (this.running === run) this.onExit(run, run.proc.exitCode);
    // On Windows, msedgewebview2.exe may take a brief moment after process exit for the OS to release file locks.
    if (run.temporary && existsSync(run.dataDir)) {
      for (let attempt = 0; attempt < 15 && existsSync(run.dataDir); attempt++) {
        await new Promise(resolve => setTimeout(resolve, 150));
        if (removeDir(run.dataDir)) break;
      }
    }
    return true;
  }

  /** Last-resort synchronous cleanup for process exit. */
  killNow(): void {
    const run = this.running;
    if (!run) return;
    this.stopping = true;
    this.running = undefined;
    if (run.proc.exitCode === null) killTreeSync(run.pid);
    for (const childPid of run.knownChildPids) {
      if (isAlive(childPid)) killTreeSync(childPid);
    }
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

  /** Lists page targets via CDP Target.getTargets, falling back to HTTP /json/list. */
  private async listPageTargets(run: Running): Promise<TargetInfo[]> {
    try {
      const { targetInfos } = await run.conn.send<{ targetInfos: TargetInfo[] }>("Target.getTargets");
      return (targetInfos ?? []).filter(isBrowsablePageTarget);
    } catch (error) {
      const httpOrigin = httpOriginFromWs(run.wsUrl);
      if (!httpOrigin) throw error;
      const list = await fetchJson<Array<{ id?: string; type?: string; title?: string; url?: string }>>(`${httpOrigin}/json/list`);
      return list
        .filter(item => typeof item.id === "string")
        .map(item => ({
          targetId: item.id as string,
          type: item.type ?? "",
          title: item.title ?? "",
          url: item.url ?? ""
        }))
        .filter(isBrowsablePageTarget);
    }
  }

  /** Brings the tab list in line with the browser. Returns tabs that appeared without being asked for. */
  async syncTabs(): Promise<Tab[]> {
    const run = this.running;
    if (!run) return [];
    const pages = await this.listPageTargets(run);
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
    let targetId: string | undefined;
    try {
      const created = await run.conn.send<{ targetId: string }>("Target.createTarget", { url: "about:blank" });
      targetId = created.targetId;
    } catch (cdpError) {
      const httpOrigin = httpOriginFromWs(run.wsUrl);
      if (!httpOrigin) throw cdpError;
      const createUrl = `${httpOrigin}/json/new?about:blank`;
      try {
        const created = await fetchJson<{ id?: string }>(createUrl, "PUT", this.cfg.commandTimeoutMs);
        targetId = created.id;
      } catch {
        const created = await fetchJson<{ id?: string }>(createUrl, "GET", this.cfg.commandTimeoutMs);
        targetId = created.id;
      }
    }
    if (!targetId) throw new ToolError("Feather did not return a target id when creating a new tab.");
    const tab = this.adopt(run, { targetId, type: "page", title: "", url: "about:blank" });
    this.activeId = tab.id;
    return tab;
  }

  async closeTab(id: string): Promise<void> {
    const run = await this.ensureStarted();
    const tab = this.tabs.get(id);
    if (!tab) throw new ToolError(`There is no tab ${id}. Open tabs: ${this.describeTabs()}.`);
    try {
      await run.conn.send("Target.closeTarget", { targetId: tab.targetId });
    } catch (cdpError) {
      const httpOrigin = httpOriginFromWs(run.wsUrl);
      if (!httpOrigin) throw cdpError;
      const res = await fetch(`${httpOrigin}/json/close/${encodeURIComponent(tab.targetId)}`, {
        method: "GET",
        signal: AbortSignal.timeout(this.cfg.commandTimeoutMs)
      });
      if (!res.ok) throw cdpError;
    }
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

  private anyOpenTab(): Tab | undefined {
    const active = this.activeId === undefined ? undefined : this.tabs.get(this.activeId);
    return active ?? [...this.tabs.values()].at(-1);
  }

  /** Lists all cookies in the browser profile (Storage.getCookies on browser target, with page-level fallback). */
  async getCookies(): Promise<BrowserCookie[]> {
    const run = await this.ensureStarted();
    try {
      const reply = await run.conn.send<{ cookies: BrowserCookie[] }>("Storage.getCookies");
      return reply.cookies ?? [];
    } catch (error) {
      if (!(error instanceof CdpError)) throw error;
    }
    const open = this.anyOpenTab();
    if (open) {
      try {
        const reply = await open.send<{ cookies: BrowserCookie[] }>("Network.getAllCookies");
        return reply.cookies ?? [];
      } catch (error) {
        if (!(error instanceof CdpError)) throw error;
      }
    }
    const reply = await run.conn.send<{ cookies: BrowserCookie[] }>("Network.getCookies");
    return reply.cookies ?? [];
  }

  /** Clears all cookies in the browser profile (Storage.clearCookies on browser target, with page-level fallback). */
  async clearCookies(): Promise<void> {
    const run = await this.ensureStarted();
    try {
      await run.conn.send("Storage.clearCookies");
      return;
    } catch (error) {
      if (!(error instanceof CdpError)) throw error;
    }
    const open = this.anyOpenTab();
    if (open) {
      try {
        await open.send("Network.clearBrowserCookies");
        return;
      } catch (error) {
        if (!(error instanceof CdpError)) throw error;
      }
    }
    await run.conn.send("Network.clearBrowserCookies");
  }

  /** Deletes matching cookies from the browser profile. */
  async deleteCookies(filter: { name: string; url?: string | undefined; domain?: string | undefined; path?: string | undefined }): Promise<void> {
    const run = await this.ensureStarted();
    const open = this.anyOpenTab();
    if (open) {
      await open.deleteCookies(filter);
      return;
    }
    const params: Record<string, unknown> = { name: filter.name };
    if (filter.url !== undefined) params.url = filter.url;
    if (filter.domain !== undefined) params.domain = filter.domain;
    if (filter.path !== undefined) params.path = filter.path;
    await run.conn.send("Network.deleteCookies", params);
  }

  /** Exports cookies + current-origin localStorage in Playwright storageState JSON format. */
  async exportStorageState(tab?: Tab): Promise<StorageState> {
    const rawCookies = await this.getCookies();
    const cookies = rawCookies.map(c => ({
      name: c.name,
      value: c.value,
      domain: c.domain,
      path: c.path,
      expires: typeof c.expires === "number" ? c.expires : -1,
      httpOnly: Boolean(c.httpOnly),
      secure: Boolean(c.secure),
      sameSite: (c.sameSite === "Strict" || c.sameSite === "None" ? c.sameSite : "Lax") as "Strict" | "Lax" | "None"
    }));
    const origins: StorageState["origins"] = [];
    const targetTab = tab ?? this.anyOpenTab();
    if (targetTab) {
      try {
        const info = await targetTab.refresh();
        if (/^https?:\/\//i.test(info.url)) {
          const origin = new URL(info.url).origin;
          const entries = await targetTab.storageList("local");
          const localStorage = Object.entries(entries).map(([name, value]) => ({ name, value }));
          origins.push({ origin, localStorage });
        }
      } catch {
        // Tab may be blank or opaque origin.
      }
    }
    return { cookies, origins };
  }

  /** Restores cookies + matching-origin localStorage from a Playwright storageState object. */
  async importStorageState(
    state: StorageState,
    tab?: Tab
  ): Promise<{ cookiesSet: number; originsRestored: number; keysSet: number }> {
    const targetTab = tab ?? (await this.tab());
    let cookiesSet = 0;
    for (const cookie of state.cookies ?? []) {
      const expires = typeof cookie.expires === "number" && cookie.expires > 0 ? cookie.expires : undefined;
      await targetTab.setCookie({
        name: cookie.name,
        value: cookie.value,
        domain: cookie.domain,
        path: cookie.path || "/",
        secure: cookie.secure,
        httpOnly: cookie.httpOnly,
        sameSite: cookie.sameSite,
        expires
      });
      cookiesSet++;
    }
    let originsRestored = 0;
    let keysSet = 0;
    const entries = state.origins ?? [];
    if (entries.length > 0) {
      let currentOrigin: string | undefined;
      try {
        const info = await targetTab.refresh();
        if (/^https?:\/\//i.test(info.url)) currentOrigin = new URL(info.url).origin;
      } catch {
        // Ignore.
      }
      for (const entry of entries) {
        if (!entry.origin || !Array.isArray(entry.localStorage)) continue;
        if (currentOrigin === entry.origin) {
          for (const kv of entry.localStorage) {
            await targetTab.storageSet("local", kv.name, kv.value);
            keysSet++;
          }
          originsRestored++;
        }
      }
    }
    return { cookiesSet, originsRestored, keysSet };
  }

  /** Sums working-set / RSS memory across the root Feather PID, its entire OS descendant tree, and CDP process info. */
  async memoryReport(run?: Running): Promise<MemoryReport | undefined> {
    const target = run ?? this.running;
    if (!target) return undefined;
    const [table, cdpInfo] = await Promise.all([
      processTable(),
      target.conn
        .send<{ processInfo?: Array<{ type: string; id: number }> }>("SystemInfo.getProcessInfo", {}, { timeoutMs: 4000 })
        .catch(() => ({ processInfo: undefined }))
    ]);
    const treePids = descendantPids(target.pid, table.children);
    const cdpTypes = new Map<number, string>();
    for (const info of cdpInfo.processInfo ?? []) {
      if (Number.isInteger(info.id) && info.id > 0) {
        cdpTypes.set(info.id, info.type ?? "");
        if (info.id !== target.pid) target.knownChildPids.add(info.id);
      }
    }
    for (const pid of treePids) {
      if (pid !== target.pid) target.knownChildPids.add(pid);
    }
    const allPids = new Set<number>([...treePids, ...cdpTypes.keys()]);
    let browserBytes = 0;
    let tabBytes = 0;
    let counted = 0;
    for (const pid of allPids) {
      const size = table.sizes.get(pid);
      if (size === undefined) continue;
      counted++;
      const cdpType = cdpTypes.get(pid)?.toLowerCase();
      if (pid === target.pid || cdpType === "browser") browserBytes += size;
      else tabBytes += size;
    }
    if (counted === 0) return undefined;
    return { totalBytes: browserBytes + tabBytes, browserBytes, tabBytes, processes: counted };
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
      const mem = await this.memoryReport(run);
      if (mem) status.memory = mem;
    } catch (error) {
      console.error(`${SERVER_NAME}: memory figures unavailable: ${error instanceof Error ? error.message : String(error)}`);
    }
    return status;
  }
}
