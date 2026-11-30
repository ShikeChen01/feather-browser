// Re-creates the memory page set in conformance-local/memory-pages/:
// real public pages saved once, with their stylesheets, pictures, fonts and
// scripts, so that every browser measured reads the same bytes from disk.
//
//   node tools/memory-pages.mjs            (from engine/; skips pages already saved)
//   node tools/memory-pages.mjs --force    (downloads every page again)
//
// What it does to each page, so that every engine gets the same work:
// - stylesheets (<link rel=stylesheet>, @import), pictures (<img src>,
//   <input type=image>, <video poster>, url() in CSS and style attributes),
//   fonts (url() in @font-face) and scripts (<script src>) are downloaded and
//   the references rewritten to the local copies;
// - srcset/sizes are removed from <img> and <source> elements inside
//   <picture> are dropped, so all browsers load the same 1x `src`;
// - <iframe>, <link rel=preload|prefetch|preconnect|dns-prefetch|modulepreload|
//   manifest|icon> and <base> are removed (the engine has no frames; the
//   others only make Chrome reach for the network);
// - <meta http-equiv=Content-Security-Policy> is removed (it would block the
//   local copies).
// Scripts are kept, so Chrome and WebView2 with JavaScript on run them; the
// measurement blocks every network name, so nothing they ask for leaves the
// machine. manifest.json lists every page with its size and what was saved.
//
// Nothing is sent anywhere except plain GET requests for public pages.

import { createHash } from "node:crypto";
import { mkdir, writeFile, readFile, rm, stat } from "node:fs/promises";
import { existsSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const engine = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const out = path.join(engine, "conformance-local", "memory-pages");
const force = process.argv.includes("--force");

const UA =
  "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/158.0.0.0 Safari/537.36";

// name, address, what kind of page it stands for.
const PAGES = [
  ["wikipedia-article", "https://en.wikipedia.org/wiki/Web_browser", "encyclopedia article with pictures"],
  ["wikipedia-table", "https://en.wikipedia.org/wiki/List_of_countries_and_dependencies_by_population", "table-heavy list"],
  ["mdn-css-display", "https://developer.mozilla.org/en-US/docs/Web/CSS/display", "documentation page"],
  ["novel-single-page", "https://standardebooks.org/ebooks/jane-austen/pride-and-prejudice/text/single-page", "long plain text (a novel)"],
  ["whatwg-parsing", "https://html.spec.whatwg.org/multipage/parsing.html", "very long specification text"],
  ["bbc-news", "https://www.bbc.com/news", "image-heavy news front page"],
  ["bootstrap-home", "https://getbootstrap.com/", "CSS-heavy landing page"],
  ["hacker-news", "https://news.ycombinator.com/", "small table-laid-out page"],
];

// The CSS2 reference-test pages are measured where they are (read-only).
const CSS2 = [
  ["css2-section-index", "conformance/wpt-css2/css/CSS2/section-index.xht", "CSS2 test: long index"],
  ["css2-table-borders", "conformance/wpt-css2/css/CSS2/tables/border-conflict-element-001d.xht", "CSS2 test: table border conflicts"],
  ["css2-background-position", "conformance/wpt-css2/css/CSS2/backgrounds/background-position-203.xht", "CSS2 test: background pictures"],
];

const MAX_RESOURCE = 16 << 20;
const MAX_PAGE_TOTAL = 64 << 20;

function decodeEntities(text) {
  return text
    .replace(/&amp;/g, "&")
    .replace(/&quot;/g, '"')
    .replace(/&#39;|&#x27;/g, "'")
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">");
}

// Waits and asks again when a server says it is busy (Wikipedia answers
// 429 to quick runs of requests).
async function get(url) {
  for (let attempt = 0; ; attempt++) {
    try {
      return await getOnce(url);
    } catch (error) {
      const busy = /HTTP (429|503)/.test(String(error.message));
      if (!busy || attempt >= 4) throw error;
      await new Promise((done) => setTimeout(done, 2000 * 2 ** attempt));
    }
  }
}

async function getOnce(url) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 30000);
  try {
    const response = await fetch(url, {
      headers: { "user-agent": UA, accept: "*/*", "accept-language": "en-US,en;q=0.9" },
      redirect: "follow",
      signal: controller.signal,
    });
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    const length = Number(response.headers.get("content-length") || 0);
    if (length > MAX_RESOURCE) throw new Error(`too large (${length})`);
    const bytes = Buffer.from(await response.arrayBuffer());
    if (bytes.length > MAX_RESOURCE) throw new Error(`too large (${bytes.length})`);
    return { bytes, type: response.headers.get("content-type") || "", url: response.url };
  } finally {
    clearTimeout(timer);
  }
}

const EXTENSIONS = {
  "text/css": ".css",
  "text/javascript": ".js",
  "application/javascript": ".js",
  "application/x-javascript": ".js",
  "image/png": ".png",
  "image/jpeg": ".jpg",
  "image/gif": ".gif",
  "image/webp": ".webp",
  "image/avif": ".avif",
  "image/svg+xml": ".svg",
  "image/x-icon": ".ico",
  "image/vnd.microsoft.icon": ".ico",
  "font/woff2": ".woff2",
  "font/woff": ".woff",
  "font/ttf": ".ttf",
  "font/otf": ".otf",
  "application/font-woff2": ".woff2",
  "application/font-woff": ".woff",
  "application/x-font-woff": ".woff",
  "application/vnd.ms-fontobject": ".eot",
};

function extensionFor(url, type, kind) {
  const mime = type.split(";")[0].trim().toLowerCase();
  if (EXTENSIONS[mime]) return EXTENSIONS[mime];
  const fromName = path.extname(new URL(url).pathname).toLowerCase();
  if (/^\.[a-z0-9]{1,5}$/.test(fromName)) return fromName;
  return kind === "css" ? ".css" : kind === "script" ? ".js" : ".bin";
}

class Saver {
  constructor(folder) {
    this.folder = folder;
    this.res = path.join(folder, "res");
    this.done = new Map(); // absolute url -> local file name (or null if failed)
    this.total = 0;
    this.saved = [];
    this.failed = [];
  }

  // Downloads `url` (once) and returns its local name inside res/, or null.
  async save(url, kind) {
    let absolute;
    try {
      absolute = new URL(url);
    } catch {
      return null;
    }
    if (absolute.protocol !== "http:" && absolute.protocol !== "https:") return null;
    absolute.hash = "";
    const key = absolute.href;
    if (this.done.has(key)) return this.done.get(key);
    this.done.set(key, null);
    if (this.total > MAX_PAGE_TOTAL) {
      this.failed.push([key, "page budget reached"]);
      return null;
    }
    try {
      const { bytes, type } = await get(key);
      const name = createHash("sha1").update(key).digest("hex").slice(0, 16) + extensionFor(key, type, kind);
      let body = bytes;
      if (kind === "css") body = Buffer.from(await this.rewriteCss(bytes.toString("utf8"), key, ""), "utf8");
      await writeFile(path.join(this.res, name), body);
      this.total += body.length;
      this.saved.push({ url: key, file: `res/${name}`, kind, bytes: body.length });
      this.done.set(key, name);
      return name;
    } catch (error) {
      this.failed.push([key, String(error.message || error)]);
      return null;
    }
  }

  // Rewrites url() and @import in CSS text found at `base`; `prefix` is
  // where res/ is seen from the file the CSS is in ("" inside res/,
  // "res/" in the page).
  async rewriteCss(text, base, prefix) {
    const jobs = [];
    const pattern = /@import\s+(?:url\(\s*)?(["']?)([^"')\s;]+)\1\s*\)?|url\(\s*(["']?)([^"')]+?)\3\s*\)/gi;
    for (const match of text.matchAll(pattern)) {
      const isImport = match[2] !== undefined;
      const raw = (isImport ? match[2] : match[4]).trim();
      if (!raw || raw.startsWith("data:") || raw.startsWith("#")) continue;
      jobs.push({ match, raw, isImport });
    }
    const replacements = new Map();
    for (const job of jobs) {
      let absolute;
      try {
        absolute = new URL(decodeEntities(job.raw), base).href;
      } catch {
        continue;
      }
      const name = await this.save(absolute, job.isImport ? "css" : "css-resource");
      if (name) replacements.set(job.match.index, { length: job.match[0].length, text: job.isImport ? `@import url("${prefix}${name}")` : `url("${prefix}${name}")` });
    }
    let result = "";
    let at = 0;
    for (const [index, { length, text: replacement }] of [...replacements].sort((a, b) => a[0] - b[0])) {
      result += text.slice(at, index) + replacement;
      at = index + length;
    }
    return result + text.slice(at);
  }
}

function attributes(tag) {
  const found = new Map();
  for (const match of tag.matchAll(/([^\s=\/<>"']+)\s*=\s*("([^"]*)"|'([^']*)'|([^\s>"']+))/g)) {
    found.set(match[1].toLowerCase(), match[3] ?? match[4] ?? match[5] ?? "");
  }
  return found;
}

function setAttribute(tag, name, value) {
  const pattern = new RegExp(`(\\s${name}\\s*=\\s*)("[^"]*"|'[^']*'|[^\\s>"']+)`, "i");
  return tag.replace(pattern, `$1"${value}"`);
}

function removeAttribute(tag, name) {
  const pattern = new RegExp(`\\s${name}\\s*=\\s*("[^"]*"|'[^']*'|[^\\s>"']+)`, "gi");
  return tag.replace(pattern, "");
}

async function replaceAsync(text, pattern, replacer) {
  const parts = [];
  let at = 0;
  for (const match of text.matchAll(pattern)) {
    parts.push(text.slice(at, match.index), await replacer(match));
    at = match.index + match[0].length;
  }
  parts.push(text.slice(at));
  return parts.join("");
}

async function savePage(name, address, kind) {
  const folder = path.join(out, name);
  if (!force && existsSync(path.join(folder, "index.html"))) {
    console.log(`${name}: already saved`);
    return JSON.parse(await readFile(path.join(folder, "page.json"), "utf8"));
  }
  await rm(folder, { recursive: true, force: true });
  await mkdir(path.join(folder, "res"), { recursive: true });
  const saver = new Saver(folder);
  const page = await get(address);
  let base = page.url;
  let html = page.bytes.toString("utf8");
  const baseTag = html.match(/<base\b[^>]*>/i);
  if (baseTag) {
    const href = attributes(baseTag[0]).get("href");
    if (href) base = new URL(decodeEntities(href), base).href;
  }
  const resolve = (raw) => {
    try {
      return new URL(decodeEntities(raw.trim()), base).href;
    } catch {
      return null;
    }
  };

  // Elements removed outright.
  html = html.replace(/<iframe\b[\s\S]*?<\/iframe\s*>/gi, "");
  html = html.replace(/<base\b[^>]*>/gi, "");
  html = html.replace(/<meta\b[^>]*http-equiv\s*=\s*["']?content-security-policy[^>]*>/gi, "");
  html = html.replace(/<source\b[^>]*>/gi, (tag) => (/\bsrcset\s*=/i.test(tag) ? "" : tag));

  html = await replaceAsync(html, /<(link|img|script|input|video)\b[^>]*>/gi, async (match) => {
    let tag = match[0];
    const element = match[1].toLowerCase();
    const attrs = attributes(tag);
    if (element === "link") {
      const rel = (attrs.get("rel") || "").toLowerCase().split(/\s+/);
      if (rel.includes("stylesheet")) {
        const absolute = attrs.has("href") && resolve(attrs.get("href"));
        const local = absolute && (await saver.save(absolute, "css"));
        tag = removeAttribute(removeAttribute(tag, "integrity"), "crossorigin");
        return local ? setAttribute(tag, "href", `res/${local}`) : tag;
      }
      if (rel.some((r) => ["preload", "prefetch", "preconnect", "dns-prefetch", "modulepreload", "manifest", "icon", "apple-touch-icon", "mask-icon"].includes(r))) return "";
      return tag;
    }
    if (element === "img" || element === "input" || element === "video") {
      tag = removeAttribute(removeAttribute(tag, "srcset"), "sizes");
      const attribute = element === "video" ? "poster" : "src";
      if (element === "input" && (attrs.get("type") || "").toLowerCase() !== "image") return tag;
      const raw = attrs.get(attribute);
      if (!raw || raw.startsWith("data:")) return tag;
      const absolute = resolve(raw);
      const local = absolute && (await saver.save(absolute, "image"));
      return local ? setAttribute(tag, attribute, `res/${local}`) : tag;
    }
    if (element === "script") {
      const raw = attrs.get("src");
      if (!raw) return tag;
      const absolute = resolve(raw);
      const local = absolute && (await saver.save(absolute, "script"));
      tag = removeAttribute(removeAttribute(tag, "integrity"), "crossorigin");
      return local ? setAttribute(tag, "src", `res/${local}`) : tag;
    }
    return tag;
  });

  // <style> blocks and style attributes.
  html = await replaceAsync(html, /(<style\b[^>]*>)([\s\S]*?)(<\/style\s*>)/gi, async (match) =>
    match[1] + (await saver.rewriteCss(match[2], base, "res/")) + match[3],
  );
  html = await replaceAsync(html, /\sstyle\s*=\s*"([^"]*url\([^"]*)"/gi, async (match) =>
    ` style="${(await saver.rewriteCss(decodeEntities(match[1]).replace(/"/g, "'"), base, "res/")).replace(/"/g, "'")}"`,
  );

  await writeFile(path.join(folder, "index.html"), html, "utf8");
  const info = {
    name,
    kind,
    address,
    saved: new Date().toISOString(),
    html_bytes: Buffer.byteLength(html),
    resources: saver.saved.length,
    resource_bytes: saver.total,
    by_kind: saver.saved.reduce((sum, item) => ((sum[item.kind] = (sum[item.kind] || 0) + item.bytes), sum), {}),
    failed: saver.failed,
    files: saver.saved,
  };
  await writeFile(path.join(folder, "page.json"), JSON.stringify(info, null, 1));
  console.log(`${name}: ${info.html_bytes} bytes of HTML, ${info.resources} files (${info.resource_bytes} bytes), ${saver.failed.length} failed`);
  return info;
}

await mkdir(out, { recursive: true });
// A blank page: what each program costs with (almost) nothing in it.
await writeFile(path.join(out, "blank.html"), "<!DOCTYPE html><title>blank</title>\n");
const manifest = [{ name: "blank", kind: "empty page", path: "conformance-local/memory-pages/blank.html" }];
for (const [name, address, kind] of PAGES) {
  try {
    const info = await savePage(name, address, kind);
    manifest.push({
      name,
      kind,
      address,
      saved: info.saved,
      path: `conformance-local/memory-pages/${name}/index.html`,
      html_bytes: info.html_bytes,
      resources: info.resources,
      resource_bytes: info.resource_bytes,
      by_kind: info.by_kind,
      failed: info.failed.length,
    });
  } catch (error) {
    console.log(`${name}: NOT SAVED (${error.message || error})`);
  }
}
for (const [name, file, kind] of CSS2) {
  const size = (await stat(path.join(engine, file))).size;
  manifest.push({ name, kind, path: file, html_bytes: size });
}
await writeFile(path.join(out, "manifest.json"), JSON.stringify(manifest, null, 1));
console.log(`manifest: ${manifest.length} pages in ${path.relative(engine, out)}`);
