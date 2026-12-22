/** Settings for feather-mcp-server, read once from the environment. */
import os from "node:os";
import path from "node:path";

export const SERVER_NAME = "feather-mcp-server";
export const SERVER_VERSION = "1.5.0";

/** Most text one tool result may carry. */
export const CHARACTER_LIMIT = 25_000;
/** How much of the page outline rides along with an action result (navigate, click, ...). */
export const ACTION_OUTLINE_CHARS = 6_000;
/** Tallest full-page screenshot, in CSS pixels. */
export const MAX_FULL_PAGE_HEIGHT = 6_000;
/** Largest PNG returned inline; bigger ones must be saved to a file. */
export const MAX_INLINE_IMAGE_BYTES = 3_500_000;

export const RELEASES_URL = "https://github.com/ShikeChen01/feather-browser/releases/latest";

export type CompatMode = "feather" | "playwright" | "devtools" | "both" | "all";

export interface Config {
  /** Explicit path to the Feather executable (FEATHER_BIN), if set. */
  featherBin: string | undefined;
  /** Folder that holds per-run profiles: <root>/sessions/<id>. */
  dataRoot: string;
  /** Fixed profile folder (FEATHER_MCP_PROFILE_DIR). Unset means a temporary profile per run. */
  profileDir: string | undefined;
  /** Longest a page load may take. */
  navTimeoutMs: number;
  /** Longest any other browser command may take. */
  commandTimeoutMs: number;
  /** Longest to wait for Feather to start. */
  launchTimeoutMs: number;
  /** Tool surface compatibility mode: default "feather", or "playwright" / "devtools" / "both" / "all". */
  compat: CompatMode;
  /** Pass --no-sandbox to Feather on Linux/macOS (FEATHER_NO_SANDBOX=1 or --no-sandbox). */
  noSandbox: boolean;
}

function intFromEnv(name: string, fallback: number, min: number, max: number): number {
  const raw = process.env[name];
  if (raw === undefined || raw.trim() === "") return fallback;
  const value = Number(raw);
  if (!Number.isFinite(value)) {
    console.error(`${SERVER_NAME}: ignoring ${name}=${raw} (not a number); using ${fallback}`);
    return fallback;
  }
  return Math.min(max, Math.max(min, Math.round(value)));
}

function nonEmpty(value: string | undefined): string | undefined {
  const trimmed = value?.trim();
  return trimmed ? trimmed : undefined;
}

export function defaultDataRoot(): string {
  if (process.platform === "win32") {
    const local = nonEmpty(process.env.LOCALAPPDATA);
    if (local) return path.join(local, "FeatherMCP");
    return path.join(os.homedir(), ".feather-mcp");
  }
  if (process.platform === "darwin") {
    return path.join(os.homedir(), "Library", "Application Support", "FeatherMCP");
  }
  const xdg = nonEmpty(process.env.XDG_DATA_HOME);
  if (xdg) return path.join(xdg, "feather-mcp");
  return path.join(os.homedir(), ".local", "share", "feather-mcp");
}

function parseCompatMode(argv: readonly string[]): CompatMode {
  let raw: string | undefined;
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "--compat") {
      const next = argv[i + 1];
      if (next !== undefined && !next.startsWith("-")) {
        raw = next;
        i++;
      } else {
        console.error(`${SERVER_NAME}: --compat requires a value (feather, playwright, devtools, both, or all); using feather`);
      }
    } else if (arg?.startsWith("--compat=")) {
      raw = arg.slice("--compat=".length);
    }
  }
  const source = raw !== undefined ? "--compat" : "FEATHER_MCP_COMPAT";
  const candidate = (raw ?? nonEmpty(process.env.FEATHER_MCP_COMPAT))?.trim().toLowerCase();
  if (!candidate) return "feather";
  if (candidate === "feather" || candidate === "playwright" || candidate === "devtools" || candidate === "both" || candidate === "all") {
    return candidate;
  }
  console.error(`${SERVER_NAME}: ignoring ${source}=${candidate} (expected feather, playwright, devtools, both, or all); using feather`);
  return "feather";
}

export function loadConfig(argv: readonly string[] = process.argv.slice(2)): Config {
  const noSandboxEnv = nonEmpty(process.env.FEATHER_NO_SANDBOX)?.toLowerCase();
  const noSandbox = noSandboxEnv === "1" || noSandboxEnv === "true" || argv.includes("--no-sandbox");
  return {
    featherBin: nonEmpty(process.env.FEATHER_BIN),
    dataRoot: nonEmpty(process.env.FEATHER_MCP_DATA_ROOT) ?? defaultDataRoot(),
    profileDir: nonEmpty(process.env.FEATHER_MCP_PROFILE_DIR),
    navTimeoutMs: intFromEnv("FEATHER_MCP_NAV_TIMEOUT_MS", 45_000, 1_000, 300_000),
    commandTimeoutMs: intFromEnv("FEATHER_MCP_COMMAND_TIMEOUT_MS", 20_000, 1_000, 300_000),
    launchTimeoutMs: intFromEnv("FEATHER_MCP_LAUNCH_TIMEOUT_MS", 45_000, 1_000, 120_000),
    compat: parseCompatMode(argv),
    noSandbox
  };
}
