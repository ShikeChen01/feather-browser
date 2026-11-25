#!/usr/bin/env node
/**
 * Differential test corpus generator & runner comparing V8 (Node.js) against
 * `feather-regexp`.
 *
 * Usage (from engine/):
 *   node crates/regexp/tools/differential.mjs           # build + run + report
 *   node crates/regexp/tools/differential.mjs --emit    # print TSV corpus to stdout
 *   node crates/regexp/tools/differential.mjs --no-build
 */

import fs from "node:fs";
import path from "node:path";
import { spawnSync, spawn } from "node:child_process";
import { fileURLToPath } from "node:url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const CRATE_DIR = path.resolve(__dirname, "..");
const ENGINE_DIR = path.resolve(CRATE_DIR, "..", "..");
const TEST262_DIR = path.join(ENGINE_DIR, "conformance", "test262", "test");

const args = new Set(process.argv.slice(2));
const emitOnly = args.has("--emit");
const noBuild = args.has("--no-build");

function encodeHexU16(str) {
  let out = "";
  for (let i = 0; i < str.length; i++) {
    out += str.charCodeAt(i).toString(16).toUpperCase().padStart(4, "0");
  }
  return out;
}

function walkJsFiles(dir, out = []) {
  if (!fs.existsSync(dir)) return out;
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      walkJsFiles(full, out);
    } else if (entry.isFile() && entry.name.endsWith(".js")) {
      out.push(full);
    }
  }
  return out;
}

/**
 * Decodes a single- or double-quoted JS string literal body (without outer quotes).
 * Returns null if invalid or contains unsupported escape.
 */
function decodeJsStringBody(body) {
  let out = "";
  let i = 0;
  while (i < body.length) {
    const ch = body[i];
    if (ch !== "\\") {
      out += ch;
      i++;
      continue;
    }
    i++;
    if (i >= body.length) return null;
    const esc = body[i++];
    switch (esc) {
      case "n": out += "\n"; break;
      case "r": out += "\r"; break;
      case "t": out += "\t"; break;
      case "b": out += "\b"; break;
      case "f": out += "\f"; break;
      case "v": out += "\v"; break;
      case "0":
        if (i < body.length && body[i] >= "0" && body[i] <= "9") return null;
        out += "\0";
        break;
      case "\\": out += "\\"; break;
      case "'": out += "'"; break;
      case '"': out += '"'; break;
      case "\n": break;
      case "\r": if (body[i] === "\n") i++; break;
      case "x": {
        const hex = body.slice(i, i + 2);
        if (!/^[0-9a-fA-F]{2}$/.test(hex)) return null;
        out += String.fromCharCode(parseInt(hex, 16));
        i += 2;
        break;
      }
      case "u": {
        if (body[i] === "{") {
          const close = body.indexOf("}", i + 1);
          if (close === -1) return null;
          const hex = body.slice(i + 1, close);
          if (!/^[0-9a-fA-F]+$/.test(hex)) return null;
          const cp = parseInt(hex, 16);
          if (cp > 0x10ffff) return null;
          out += String.fromCodePoint(cp);
          i = close + 1;
        } else {
          const hex = body.slice(i, i + 4);
          if (!/^[0-9a-fA-F]{4}$/.test(hex)) return null;
          out += String.fromCharCode(parseInt(hex, 16));
          i += 4;
        }
        break;
      }
      default:
        out += esc;
        break;
    }
  }
  return out;
}

/**
 * Lightweight JS scanner that extracts:
 *  - regex literals `/pattern/flags`
 *  - `RegExp("pattern", "flags")` calls with string literal arguments
 *  - short string literals in the same file (for pairing as test inputs)
 */
function harvestFile(text) {
  const regexes = []; // { pattern, flags }
  const strings = [];
  const n = text.length;
  let i = 0;
  // Track whether `/` at current position can begin a RegExp literal.
  let canStartRegex = true;

  const prevKeywords = new Set([
    "return", "case", "throw", "in", "of", "typeof", "void", "delete",
    "new", "yield", "await", "else", "do",
  ]);

  while (i < n) {
    const c = text[i];
    if (c === " " || c === "\t" || c === "\r" || c === "\n" || c === "\f" || c === "\v") {
      i++;
      continue;
    }
    // Single-line comment
    if (c === "/" && text[i + 1] === "/") {
      i += 2;
      while (i < n && text[i] !== "\n" && text[i] !== "\r") i++;
      continue;
    }
    // Multi-line comment
    if (c === "/" && text[i + 1] === "*") {
      i += 2;
      while (i + 1 < n && !(text[i] === "*" && text[i + 1] === "/")) i++;
      i += 2;
      continue;
    }
    // String literal
    if (c === '"' || c === "'") {
      const quote = c;
      const start = i + 1;
      i++;
      while (i < n && text[i] !== quote) {
        if (text[i] === "\\") i += 2;
        else if (text[i] === "\n" || text[i] === "\r") break;
        else i++;
      }
      if (i < n && text[i] === quote) {
        const raw = text.slice(start, i);
        i++;
        if (raw.length <= 256) {
          const decoded = decodeJsStringBody(raw);
          if (decoded !== null) strings.push(decoded);
        }
      }
      canStartRegex = false;
      continue;
    }
    // Template literal (skip contents cleanly)
    if (c === "`") {
      i++;
      while (i < n && text[i] !== "`") {
        if (text[i] === "\\") i += 2;
        else i++;
      }
      if (i < n) i++;
      canStartRegex = false;
      continue;
    }
    // Regex literal
    if (c === "/" && canStartRegex) {
      const patStart = i + 1;
      let j = patStart;
      let inClass = false;
      let ok = false;
      while (j < n) {
        const ch = text[j];
        if (ch === "\n" || ch === "\r" || ch === "\u2028" || ch === "\u2029") break;
        if (ch === "\\") {
          j += 2;
          continue;
        }
        if (ch === "[") inClass = true;
        else if (ch === "]") inClass = false;
        else if (ch === "/" && !inClass) {
          ok = true;
          break;
        }
        j++;
      }
      if (ok && j > patStart) {
        const pat = text.slice(patStart, j);
        let fEnd = j + 1;
        while (fEnd < n && /[a-zA-Z]/.test(text[fEnd])) fEnd++;
        const flg = text.slice(j + 1, fEnd);
        if (pat.length <= 512 && flg.length <= 10) {
          regexes.push({ pattern: pat, flags: flg });
        }
        i = fEnd;
        canStartRegex = false;
        continue;
      }
    }
    // Identifier / keyword (also detect RegExp("pat", "flags"))
    if (/[a-zA-Z_$]/.test(c)) {
      const start = i;
      while (i < n && /[a-zA-Z0-9_$]/.test(text[i])) i++;
      const word = text.slice(start, i);
      if (word === "RegExp") {
        // Peek for `("pat"[, "flags"])`
        let k = i;
        while (k < n && (text[k] === " " || text[k] === "\t")) k++;
        if (text[k] === "(") {
          k++;
          while (k < n && (text[k] === " " || text[k] === "\t")) k++;
          const q1 = text[k];
          if (q1 === '"' || q1 === "'") {
            let pEnd = k + 1;
            while (pEnd < n && text[pEnd] !== q1) {
              if (text[pEnd] === "\\") pEnd += 2;
              else if (text[pEnd] === "\n" || text[pEnd] === "\r") break;
              else pEnd++;
            }
            if (pEnd < n && text[pEnd] === q1) {
              const patRaw = text.slice(k + 1, pEnd);
              const pat = patRaw.length <= 512 ? decodeJsStringBody(patRaw) : null;
              let m = pEnd + 1;
              while (m < n && (text[m] === " " || text[m] === "\t")) m++;
              let flg = null;
              if (text[m] === ")") {
                flg = "";
              } else if (text[m] === ",") {
                m++;
                while (m < n && (text[m] === " " || text[m] === "\t")) m++;
                const q2 = text[m];
                if (q2 === '"' || q2 === "'") {
                  let fEnd = m + 1;
                  while (fEnd < n && text[fEnd] !== q2) {
                    if (text[fEnd] === "\\") fEnd += 2;
                    else if (text[fEnd] === "\n" || text[fEnd] === "\r") break;
                    else fEnd++;
                  }
                  if (fEnd < n && text[fEnd] === q2) {
                    flg = decodeJsStringBody(text.slice(m + 1, fEnd));
                  }
                }
              }
              if (pat !== null && flg !== null && flg.length <= 10) {
                regexes.push({ pattern: pat, flags: flg });
              }
            }
          }
        }
      }
      canStartRegex = prevKeywords.has(word);
      continue;
    }
    // Number
    if (c >= "0" && c <= "9") {
      while (i < n && /[0-9a-zA-Z._]/.test(text[i])) i++;
      canStartRegex = false;
      continue;
    }
    // Punctuators
    if (c === ")" || c === "]" || c === "}") {
      canStartRegex = false;
    } else {
      canStartRegex = true;
    }
    i++;
  }
  return { regexes, strings };
}

function harvestTest262(addCase) {
  const dirs = [
    ["test262:RegExp", path.join(TEST262_DIR, "built-ins", "RegExp")],
    ["test262:annexB/RegExp", path.join(TEST262_DIR, "annexB", "built-ins", "RegExp")],
    ["test262:literals/regexp", path.join(TEST262_DIR, "language", "literals", "regexp")],
    ["test262:String.match", path.join(TEST262_DIR, "built-ins", "String", "prototype", "match")],
    ["test262:String.matchAll", path.join(TEST262_DIR, "built-ins", "String", "prototype", "matchAll")],
    ["test262:String.replace", path.join(TEST262_DIR, "built-ins", "String", "prototype", "replace")],
    ["test262:String.replaceAll", path.join(TEST262_DIR, "built-ins", "String", "prototype", "replaceAll")],
    ["test262:String.search", path.join(TEST262_DIR, "built-ins", "String", "prototype", "search")],
    ["test262:String.split", path.join(TEST262_DIR, "built-ins", "String", "prototype", "split")],
  ];

  for (const [label, dir] of dirs) {
    const files = walkJsFiles(dir);
    for (const file of files) {
      const text = fs.readFileSync(file, "utf8");
      // Skip giant generated property-escape data files (> 40 KiB) during raw
      // harvest; all Unicode properties are systematically tested below.
      if (text.length > 40_000 && file.includes("property-escapes")) {
        // Still harvest the regex literal from the file with a compact sample input!
        const m = text.match(/\/([^\n]+)\/([dgimsuvy]+)/);
        if (m) {
          addCase(label, m[1], m[2], "aA0_\u00DF\u017F\u212A\u03A3\u03C3\u03C2\u3042\u4E00\u{1F600}\u{1F1FA}\u{1F1F8}");
        }
        continue;
      }
      const { regexes, strings } = harvestFile(text);
      if (regexes.length === 0) continue;

      // Filter candidate input strings from the same file (unique, len <= 64).
      const uniqueInputs = [];
      const seenInp = new Set();
      for (const s of strings) {
        if (s.length <= 64 && !seenInp.has(s)) {
          seenInp.add(s);
          uniqueInputs.push(s);
          if (uniqueInputs.length >= 6) break;
        }
      }
      if (uniqueInputs.length === 0) {
        uniqueInputs.push("", "abc123", "a\nb");
      }

      const maxPerFile = 24;
      let added = 0;
      for (const { pattern, flags } of regexes) {
        for (const inp of uniqueInputs.slice(0, 3)) {
          addCase(label, pattern, flags, inp);
          added++;
          if (added >= maxPerFile) break;
        }
        if (added >= maxPerFile) break;
      }
    }
  }
}

function generateFeatureCases(addCase) {
  const add = (group, pattern, flags, inputs) => {
    for (const inp of inputs) {
      addCase("gen:" + group, pattern, flags, inp);
    }
  };

  // 1. Alternatives & precedence
  add("alternatives", "a|ab", "", ["ab", "a", "b", ""]);
  add("alternatives", "ab|a", "", ["ab", "a", "b"]);
  add("alternatives", "|a", "", ["a", ""]);
  add("alternatives", "a|", "", ["a", ""]);
  add("alternatives", "a||b", "", ["a", "b", ""]);
  add("alternatives", "(a|ab)(b|bc)", "", ["abc", "abb", "abbc"]);
  add("alternatives", "(?:a|b|c|d|e)+", "", ["edcba", "x"]);

  // 2. Greedy, lazy, counted loops, {0}, empty-loop checks, capture resets
  add("quantifiers", "a*", "", ["", "aaa", "baa"]);
  add("quantifiers", "a*?", "", ["", "aaa", "baa"]);
  add("quantifiers", "a+", "", ["", "a", "aaa"]);
  add("quantifiers", "a+?", "", ["", "a", "aaa"]);
  add("quantifiers", "a?", "", ["", "a", "aa"]);
  add("quantifiers", "a??", "", ["", "a", "aa"]);
  add("quantifiers", "(a){0}", "", ["", "a", "aa"]);
  add("quantifiers", "(a){0,0}", "", ["", "a"]);
  add("quantifiers", "(a){0,1}", "", ["", "a", "aa"]);
  add("quantifiers", "(a){0,1}?", "", ["", "a", "aa"]);
  add("quantifiers", "(a){2,4}", "", ["a", "aa", "aaa", "aaaa", "aaaaa"]);
  add("quantifiers", "(a){2,4}?", "", ["a", "aa", "aaa", "aaaa", "aaaaa"]);
  add("quantifiers", "(a){2,}", "", ["a", "aa", "aaaa"]);
  add("quantifiers", "(a){2,}?", "", ["a", "aa", "aaaa"]);
  add("quantifiers", "(a){2,4}?$", "", ["aa", "aaa", "aaaa", "aaaaa"]);
  add("quantifiers", "(?:){1000000000}", "", ["", "a"]);
  add("quantifiers", "(a){1000000000}", "", ["", "aaa"]);

  // Empty-loop checks (RepeatMatcher)
  add("empty-loop", "(a*)*", "", ["", "a", "aa"]);
  add("empty-loop", "(a*)*?", "", ["", "a", "aa"]);
  add("empty-loop", "(a*)?", "", ["", "a", "aa"]);
  add("empty-loop", "(a*)??", "", ["", "a", "aa"]);
  add("empty-loop", "(a*)??$", "", ["", "a", "aa"]);
  add("empty-loop", "(a*)?$", "", ["", "a", "aa"]);
  add("empty-loop", "(a*)+", "", ["", "a", "aa"]);
  add("empty-loop", "(a*)+?", "", ["", "a", "aa"]);
  add("empty-loop", "(a*){1,2}", "", ["", "a", "aa"]);
  add("empty-loop", "(a*){2,4}", "", ["", "a", "aa"]);
  add("empty-loop", "(a*){0,2}?$", "", ["", "a", "aa"]);
  add("empty-loop", "(a*){1,3}?$", "", ["", "a", "aa"]);
  add("empty-loop", "(a|b?)*", "", ["", "a", "ab", "b"]);
  add("empty-loop", "(?:(a)|b?){1,3}", "", ["", "a", "ab", "ba"]);
  add("empty-loop", "(?:(a)|(b))+$", "", ["a", "b", "ab", "ba", "aba"]);
  add("empty-loop", "(?:(a)|b){2}", "", ["aa", "ab", "ba", "bb"]);
  add("empty-loop", "((a)?)+", "", ["", "a", "aa"]);
  add("empty-loop", "(?=(a))*", "", ["", "a"]);
  add("empty-loop", "(?=(a)){0}", "", ["", "a"]);
  add("empty-loop", "(?=(a)){2}", "", ["", "a"]);
  add("empty-loop", "(?=(a))+", "", ["", "a"]);
  add("empty-loop", "(?:(a)|){2,3}", "", ["", "a", "aa"]);
  add("empty-loop", "(?:a|){0,3}x", "", ["x", "ax", "aax", "aaax", "a"]);
  add("empty-loop", "((?:a|b?)*)c", "", ["c", "ac", "bc", "abc"]);

  // 3. Backreferences (numbered, named, duplicate named, forward, self, case-insensitive)
  add("backref", "(a)\\1", "", ["aa", "ab", "aA"]);
  add("backref", "(a)\\1", "i", ["aa", "aA", "Aa", "AA", "ab"]);
  add("backref", "\\1(a)", "", ["a", "aa"]);
  add("backref", "\\1(a)", "u", ["a", "aa"]);
  add("backref", "(a\\1)+", "", ["a", "aa", "aaa"]);
  add("backref", "(a|\\1b)+", "", ["a", "aab", "aabaab"]);
  add("backref", "((a)|b)\\2", "", ["aa", "ab", "b", "ba"]);
  add("backref", "(?<x>a)\\k<x>", "", ["aa", "ab"]);
  add("backref", "(?<x>a)\\k<x>", "u", ["aa", "ab"]);
  add("backref", "\\k<x>(?<x>a)", "u", ["a", "aa"]);
  add("backref", "(?:(?<a>x)|(?<a>y))\\k<a>", "", ["xx", "yy", "xy", "yx"]);
  add("backref", "(?:(?<a>x)|(?<a>y))+\\k<a>", "", ["xx", "xyy", "xyx", "yxx"]);
  add("backref", "(?:(?<a>x)|(?<a>y))\\k<a>", "iu", ["xX", "yY", "xY"]);
  add("backref", "(a)(?i:\\1)", "", ["aa", "aA", "Aa"]);
  add("backref", "(a)(?-i:\\1)", "i", ["aa", "aA", "Aa", "AA"]);
  add("backref", "(?i:(a))\\1", "", ["aa", "aA", "Aa", "AA"]);
  add("backref", "(\\u03A3)\\1", "i", ["\u03A3\u03C3", "\u03A3\u03C2", "\u03C3\u03C2"]);
  add("backref", "(\\u03A3)\\1", "iu", ["\u03A3\u03C3", "\u03A3\u03C2", "\u03C3\u03C2"]);
  add("backref", "(k)\\1", "i", ["kK", "k\u212A", "\u212Ak"]);
  add("backref", "(k)\\1", "iu", ["kK", "k\u212A", "\u212Ak"]);
  add("backref", "(s)\\1", "i", ["sS", "s\u017F"]);
  add("backref", "(s)\\1", "iu", ["sS", "s\u017F"]);
  add("backref", "(\\uD83D)\\1", "u", ["\uD83D\uD83D", "\uD83D\uD83D\uDE00"]);
  add("backref", "(\\uD83D)\\1", "", ["\uD83D\uD83D", "\uD83D\uD83D\uDE00"]);
  add("backref", "(\u{10400})\\1", "iu", ["\u{10400}\u{10428}", "\u{10428}\u{10400}"]);

  // 4. Lookahead and lookbehind
  add("lookaround", "a(?=b)", "", ["ab", "ac", "a"]);
  add("lookaround", "a(?!b)", "", ["ab", "ac", "a"]);
  add("lookaround", "(?=(a+))a+b", "", ["aaab", "ab"]);
  add("lookaround", "(?=(a|ab))ab", "", ["ab", "a"]); // atomic lookahead!
  add("lookaround", "(?=(a|ab))c|ab", "", ["ab"]); // capture rollback on outer backtrack!
  add("lookaround", "(?!(a))a", "", ["a", "b"]);
  add("lookaround", "(?!(a))b", "", ["b", "a"]);
  add("lookaround", "(?<=a)b", "", ["ab", "cb", "b"]);
  add("lookaround", "(?<!a)b", "", ["ab", "cb", "b"]);
  add("lookaround", "(?<=(\\d+))x", "", ["123x", "a99x", "x"]);
  add("lookaround", "(?<=(\\d+?))x", "", ["123x", "a99x"]);
  add("lookaround", "(?<=a|ab)c", "", ["abc", "ac", "bc"]);
  add("lookaround", "(?<=(a|ab))c", "", ["abc", "ac"]);
  add("lookaround", "(?<=(ab|a))c", "", ["abc", "ac"]);
  add("lookaround", "(?<=(a)\\1)$", "", ["aa", "a", "ba"]);
  add("lookaround", "(?<=\\1(a))$", "", ["aa", "a", "ba"]);
  add("lookaround", "(?<=\\1(a))b", "i", ["aAb", "Aab", "aab", "ab"]);
  add("lookaround", "(?<=\\k<x>(?<x>a))$", "u", ["aa", "ab"]);
  add("lookaround", "(?<=a(?=b))b", "", ["ab", "ac"]);
  add("lookaround", "(?=(?<=a)b)b", "", ["ab", "cb"]);
  add("lookaround", "(?<=(?<=a)b)c", "", ["abc", "dbc"]);
  add("lookaround", "(?<=(?<!a)b)c", "", ["abc", "dbc"]);
  add("lookaround", "(?<=(a|ab))c|abc", "", ["abc"]);
  add("lookaround", "(?<!(a))b", "", ["ab", "cb"]);
  add("lookaround", "(?<=\\u{1F600}).", "u", ["\u{1F600}a", "\u{1F600}\u{1F601}"]);
  add("lookaround", "(?<=.)\\u{1F600}", "u", ["a\u{1F600}", "\u{1F601}\u{1F600}"]);
  add("lookaround", "(?<=([a-z]+))\\1", "", ["abcabc", "ababc"]);
  add("lookaround", "(?<=(\\w+))\\1", "", ["foo_foo_", "abab"]);

  // 5. Assertions ^ $ \b \B with m, i, u, modifiers
  add("assertions", "^a", "", ["a", "b\na", "\na"]);
  add("assertions", "^a", "m", ["a", "b\na", "\na", "b\ra", "b\u2028a", "b\u2029a"]);
  add("assertions", "a$", "", ["a", "a\nb", "a\n"]);
  add("assertions", "a$", "m", ["a", "a\nb", "a\n", "a\rb", "a\u2028b", "a\u2029b"]);
  add("assertions", "(?m:^a$)", "", ["a", "x\na\ny", "x\ra\ry"]);
  add("assertions", "(?-m:^a$)", "m", ["a", "x\na\ny"]);
  add("assertions", "\\b\\w+\\b", "", ["foo bar_1", "  hi! "]);
  add("assertions", "\\B\\w+\\B", "", ["abc", "a", "abcd"]);
  add("assertions", "\\b", "i", ["k", "\u212A", "s", "\u017F", "a\u017Fb", " \u212A "]);
  add("assertions", "\\b", "iu", ["k", "\u212A", "s", "\u017F", "a\u017Fb", " \u212A "]);
  add("assertions", "\\B", "iu", ["k", "\u212A", "s", "\u017F", "a\u017Fb", " \u212A "]);
  add("assertions", "(?i:\\b)", "u", ["\u212A", "\u017F", "a\u017F"]);
  add("assertions", "(?-i:\\b)", "iu", ["\u212A", "\u017F", "a\u017F"]);

  // 6. Modifiers (?ims-ims:...) and dotAll s
  add("modifiers", ".", "", ["a", "\n", "\r", "\u2028", "\u2029", "\u{1F600}"]);
  add("modifiers", ".", "s", ["a", "\n", "\r", "\u2028", "\u2029", "\u{1F600}"]);
  add("modifiers", ".", "su", ["a", "\n", "\r", "\u2028", "\u2029", "\u{1F600}"]);
  add("modifiers", "(?s:.)", "", ["a", "\n", "\r", "\u2028", "\u2029"]);
  add("modifiers", "(?-s:.)", "s", ["a", "\n", "\r", "\u2028", "\u2029"]);
  add("modifiers", "(?i:a(?-i:b)c)", "", ["abc", "AbC", "ABC", "aBc"]);
  add("modifiers", "(?i:[a-z])", "v", ["a", "A", "k", "\u212A", "s", "\u017F"]);
  add("modifiers", "(?-i:[a-z])", "iv", ["a", "A", "k", "\u212A", "s", "\u017F"]);
  add("modifiers", "(?i:[^a])", "v", ["a", "A", "b"]);
  add("modifiers", "(?-i:[^a])", "iv", ["a", "A", "b"]);
  add("modifiers", "(?im-s:^a.$)", "s", ["A\n", "x\nAx\ny", "x\nA\n\ny"]);

  // 7. Case folding (i, iu, iv)
  const foldSample = "aAkKsS\u00DF\u0130\u0131\u017F\u212A\u03A3\u03C3\u03C2\u1E9E\u{10400}\u{10428}";
  for (const flags of ["i", "iu", "iv"]) {
    for (const pat of [
      "k", "K", "\\u212A", "s", "S", "\\u017F", "\\u00DF", "\\u0130", "\\u0131",
      "\\u03A3", "\\u03C3", "\\u03C2", "[a-z]", "[^a-z]", "\\w", "\\W", "[\\w]", "[\\W]", "[^\\w]",
    ]) {
      add("case-fold", pat, flags, [foldSample]);
    }
  }
  add("case-fold", "\\u{10400}", "iu", [foldSample]);
  add("case-fold", "[\\u{10400}-\\u{10410}]", "iu", [foldSample]);
  add("case-fold", "[^\\u{10400}-\\u{10410}]", "iv", [foldSample]);

  // 8. Annex B escapes, legacy octals, character classes
  add("annex-b", "\\08", "", ["\x008", "\x08"]);
  add("annex-b", "\\18+", "", ["\x01888", "\x018"]);
  add("annex-b", "\\400", "", [" 0", "\x00"]);
  add("annex-b", "\\81+", "", ["8111", "8"]);
  add("annex-b", "\\07\\077\\377", "", ["\x07\x3f\xff"]);
  add("annex-b", "[\\d-x]", "", ["0", "5", "-", "x", "a", "y"]);
  add("annex-b", "[\\d-a-z]", "", ["0", "-", "a", "b", "z"]);
  add("annex-b", "[\\c0\\c9\\c_]", "", ["\x10", "\x19", "\x1f", "c", "0"]);
  add("annex-b", "[\\c-z]", "", ["\\", "c", "m", "z", "a"]);
  add("annex-b", "\\c+", "", ["\\ccc", "\\c", "c"]);
  add("annex-b", "\\c1", "", ["\\c1", "\x11"]);
  add("annex-b", "\\u{12}", "", ["uuuuuuuuuuuu", "u{12}"]);
  add("annex-b", "[\\u{12}]", "", ["u", "{", "1", "2", "}", "\x12"]);
  add("annex-b", "\\x4{2}", "", ["x44", "A"]);
  add("annex-b", "\\p{2}", "", ["pp", "p"]);
  add("annex-b", "\\k{2}", "", ["kk", "k"]);
  add("annex-b", "\\k<a>", "", ["k<a>", "a"]);
  add("annex-b", "{1,a}", "", ["{1,a}"]);
  add("annex-b", "a{1,a}", "", ["a{1,a}"]);
  add("annex-b", "}]", "", ["}]"]);
  add("annex-b", "[-a]", "", ["-", "a", "b"]);
  add("annex-b", "[a-]", "", ["-", "a", "b"]);
  add("annex-b", "[--a]", "", ["-", "0", "A", "a", "b"]);
  add("annex-b", "[]", "", ["", "a"]);
  add("annex-b", "[^]", "", ["", "a", "\n", "\u{1F600}"]);
  add("annex-b", "[\\b\\B]", "", ["\x08", "B", "b"]);
  add("annex-b", "(?<\uD801\uDC37>a)\\k<\uD801\uDC37>", "", ["aa", "ab"]);

  // 9. v-mode set operations, nested classes, \q{...}
  add("v-sets", "[[a-z]&&[aeiou]]", "v", ["a", "b", "e", "A"]);
  add("v-sets", "[[a-z]--[aeiou]]", "v", ["a", "b", "e", "z"]);
  add("v-sets", "[[a-z]--[A-Z]]", "iv", ["a", "A", "b", "0"]);
  add("v-sets", "[[a-z]&&[A-Z]]", "iv", ["a", "A", "b", "\u017F", "\u212A", "0"]);
  add("v-sets", "[\\p{ASCII}&&\\p{Decimal_Number}]", "v", ["0", "9", "\u0660", "a"]);
  add("v-sets", "[\\p{Letter}--[a-z]--[A-Z]]", "v", ["a", "Z", "\u00E9", "\u03B1", "1"]);
  add("v-sets", "[[^a-z]&&[^A-Z]&&\\p{ASCII}]", "v", ["a", "Z", "0", "!", "\u00E9"]);
  add("v-sets", "[\\q{a|ab}]", "v", ["ab", "a", "b", ""]);
  add("v-sets", "[\\q{ab|a}]", "v", ["ab", "a", "b"]);
  add("v-sets", "[\\q{a|ab}]b", "v", ["ab", "abb"]);
  add("v-sets", "[\\q{|a}]", "v", ["a", "b", ""]);
  add("v-sets", "[\\q{a|}]", "v", ["a", "b", ""]);
  add("v-sets", "(?<=[\\q{b|ab}])$", "v", ["ab", "b", "a"]);
  add("v-sets", "(?<=([\\q{b|ab}]))$", "v", ["ab", "b"]);
  add("v-sets", "(?<=([\\q{b|ab}]))c", "v", ["abc", "bc"]);
  add("v-sets", "[\\q{aB}--[\\q{Ab}]]", "iv", ["ab", "Ab", "aB", "AB"]);
  add("v-sets", "[\\q{aB}]", "iv", ["ab", "Ab", "aB", "AB", "ac"]);
  add("v-sets", "[\\q{a|ab}--a]", "iv", ["a", "A", "ab", "Ab"]);
  add("v-sets", "[\\q{a|ab}&&[a-z]]", "v", ["a", "ab", "b"]);
  add("v-sets", "[^[\\q{ab}&&[a]]]", "v", ["a", "b", "ab"]);
  add("v-sets", "[^\\q{a}]", "v", ["a", "b"]);
  add("v-sets", "[\\--z]", "v", ["-", "0", "a", "z", "~"]);
  add("v-sets", "[\\---a]", "v", ["-", "a", "b"]);
  add("v-sets", "[^^a]", "v", ["^", "a", "b"]);
  add("v-sets", "[]", "v", ["", "a"]);
  add("v-sets", "[^]", "v", ["", "a", "\n", "\u{1F600}"]);

  // 10. Unicode property escapes \p / \P (GC, Script, Script_Extensions, all 53 Binary, all 7 Strings)
  const propSample = "aA0_ !\n\u00A0\u00DF\u017F\u212A\u03A3\u03C3\u03C2\u0410\u05D0\u0627\u0905\u3042\u30A2\u4E00\uAC00\u{1F600}\u{1F1FA}\u{1F1F8}\u{10400}\u0301\u200D\uFE0F\u2028";
  const emojiSample = "#\uFE0F\u20E3 1\uFE0F\u20E3 \u{1F44B}\u{1F3FD} \u{1F1FA}\u{1F1F8} \u{1F3F4}\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F} \u{1F468}\u200D\u{1F469}\u200D\u{1F467} \u231A \u2764\uFE0F \u{1F600} a";

  for (const p of [
    "L", "LC", "Lu", "Ll", "Lt", "Lm", "Lo", "M", "Mn", "Mc", "Me",
    "N", "Nd", "Nl", "No", "P", "Pc", "Pd", "Ps", "Pe", "Pi", "Pf", "Po",
    "S", "Sm", "Sc", "Sk", "So", "Z", "Zs", "Zl", "Zp", "C", "Cc", "Cf", "Cs", "Co", "Cn",
    "gc=Letter", "General_Category=Decimal_Number", "cntrl", "digit", "punct",
    "sc=Latin", "Script=Greek", "sc=Han", "sc=Hiragana", "sc=Katakana", "sc=Common",
    "sc=Inherited", "sc=Unknown", "sc=Zzzz", "sc=Copt", "sc=Qaac", "sc=Qaai",
    "sc=Beria_Erfe", "sc=Sidetic", "sc=Tai_Yo", "sc=Tolong_Siki",
    "scx=Latin", "scx=Greek", "scx=Common", "scx=Han", "Script_Extensions=Hiragana",
  ]) {
    add("unicode-props", `\\p{${p}}`, "u", [propSample]);
    add("unicode-props", `\\P{${p}}`, "u", [propSample]);
  }

  // All 53 ECMA-262 binary properties
  const allBinary = [
    "ASCII", "ASCII_Hex_Digit", "Alphabetic", "Any", "Assigned",
    "Bidi_Control", "Bidi_Mirrored", "Case_Ignorable", "Cased",
    "Changes_When_Casefolded", "Changes_When_Casemapped", "Changes_When_Lowercased",
    "Changes_When_NFKC_Casefolded", "Changes_When_Titlecased", "Changes_When_Uppercased",
    "Dash", "Default_Ignorable_Code_Point", "Deprecated", "Diacritic",
    "Emoji", "Emoji_Component", "Emoji_Modifier", "Emoji_Modifier_Base",
    "Emoji_Presentation", "Extended_Pictographic", "Extender",
    "Grapheme_Base", "Grapheme_Extend", "Hex_Digit",
    "IDS_Binary_Operator", "IDS_Trinary_Operator", "ID_Continue", "ID_Start",
    "Ideographic", "Join_Control", "Logical_Order_Exception", "Lowercase",
    "Math", "Noncharacter_Code_Point", "Pattern_Syntax", "Pattern_White_Space",
    "Quotation_Mark", "Radical", "Regional_Indicator", "Sentence_Terminal",
    "Soft_Dotted", "Terminal_Punctuation", "Unified_Ideograph", "Uppercase",
    "Variation_Selector", "White_Space", "XID_Continue", "XID_Start", "space",
  ];
  for (const b of allBinary) {
    add("unicode-binary", `\\p{${b}}`, "u", [propSample]);
    add("unicode-binary", `\\P{${b}}`, "v", [propSample]);
  }

  // Subtle iu vs iv complement of \p/\P
  for (const pat of ["\\p{Lowercase}", "\\P{Lowercase}", "[\\p{Lowercase}]", "[^\\p{Lowercase}]", "[^\\P{Lowercase}]"]) {
    add("unicode-case", pat, "iu", ["aAkK\u212A1!"]);
    add("unicode-case", pat, "iv", ["aAkK\u212A1!"]);
  }

  // All 7 ECMA-262 properties of strings
  for (const sp of [
    "Basic_Emoji",
    "Emoji_Keycap_Sequence",
    "RGI_Emoji_Modifier_Sequence",
    "RGI_Emoji_Flag_Sequence",
    "RGI_Emoji_Tag_Sequence",
    "RGI_Emoji_ZWJ_Sequence",
    "RGI_Emoji",
  ]) {
    add("unicode-strings", `\\p{${sp}}`, "v", [emojiSample]);
    add("unicode-strings", `[\\p{${sp}}]`, "iv", [emojiSample]);
    add("unicode-strings", `(?<=\\p{${sp}}) `, "v", [emojiSample]);
  }

  // 11. UTF-16 & lone surrogates
  const surrInputs = [
    "\u{1F600}",
    "a\u{1F600}b",
    "\uD83D",
    "\uDE00",
    "\uDE00\uD83D",
    "\uD83D\uD83D\uDE00",
    "\uD83D\uDE00\uDE00",
  ];
  for (const flags of ["", "u", "v"]) {
    for (const pat of [".", "^", "$", "\\uD83D", "\\uDE00", "\\uD83D\\uDE00", "[\\uD800-\\uDFFF]"]) {
      add("surrogates", pat, flags, surrInputs);
    }
  }
  add("surrogates", "\\u{1F600}", "u", surrInputs);
  add("surrogates", "[\\u{1F600}-\\u{1F64F}]", "u", surrInputs);

  // 12. Invalid patterns & flags (syntax error agreement)
  const invalidCases = [
    ["a", "uv"],
    ["a", "gg"],
    ["a", "z"],
    ["(", ""], [")", ""], ["a**", ""], ["*", ""], ["+a", ""], ["a{2,1}", ""],
    ["{1}", ""], ["{2,1}", ""], ["^*", ""], ["$+", ""], ["\\b*", ""], ["\\B?", ""],
    ["[b-a]", ""], ["[", ""], ["\\", ""], ["\\1", "u"], ["{", "u"], ["{*", "u"],
    ["}?", "u"], ["]", "u"], ["a{1", "u"], ["(?!.){0,}?", "u"], ["(?=a)*", "u"],
    ["(?<=a)*", ""], ["(?<!a)+", ""], ["\\u{110000}", "u"], ["\\u{}", "u"],
    ["\\ux", "u"], ["\\x1", "u"], ["\\c", "u"], ["\\-", "u"], ["\\a", "u"],
    ["\\00", "u"], ["[\\d-x]", "u"], ["[\\1]", "u"], ["[\\B]", "u"],
    ["\\p{}", "u"], ["\\p{L", "u"], ["\\p{Unknown_Prop}", "u"],
    ["\\p{Script=Hrkt}", "u"], ["\\p{Script=Katakana_Or_Hiragana}", "u"],
    ["\\p{Basic_Emoji}", "u"], ["\\P{Basic_Emoji}", "v"],
    ["(?<a>x)(?<a>y)", ""], ["(?<a>x)(?<a>y)", "u"], ["(?<a>x)|(?:(?<a>y)(?<a>z))", "u"],
    ["(?<a>(?<a>x))", "u"], ["(?<a>x|(?<a>y))", "u"],
    ["(?<1a>x)", ""], ["(?<>x)", ""], ["(?<a>x)\\k<b>", ""], ["\\k<b>", "u"],
    ["(?<a>x)\\k", ""], ["(?<a>x)\\k{2}", ""],
    ["(?i", ""], ["(?ii:a)", ""], ["(?i-i:a)", ""], ["(?-:a)", ""], ["(?x:a)", ""],
    ["[a-b--c]", "v"], ["[a-b&&c]", "v"], ["[a-z&&[aeiou]]", "v"], ["[a--b-c]", "v"],
    ["[a&&b&&&c]", "v"], ["[a&&b--c]", "v"], ["[a b&&c]", "v"], ["[a--]", "v"],
    ["[&&a]", "v"], ["[a-]", "v"], ["[-a]", "v"], ["[(]", "v"], ["[a||b]", "v"],
    ["[z-a]", "v"], ["[[a]", "v"], ["[^\\q{ab}]", "v"], ["[^\\q{}]", "v"],
    ["[^[\\q{ab}--\\q{ab}]]", "v"], ["[\\q{!!}]", "v"], ["[\\q{&&}]", "v"],
    ["[\\q{a-b}]", "v"], ["[\\q{\\d}]", "v"], ["[^^^a]", "v"],
    ["[\u{1F600}-\u{1F64F}]", ""], // surrogate pair range out of order in non-u mode!
    ["[\\c-a]", ""],
  ];
  for (const [pat, flg] of invalidCases) {
    addCase("gen:syntax-errors", pat, flg, "");
  }

  // 13. Extra tricky nested backtracking, lookaround & Annex B interactions
  add("backref", "(a|ab){2}c", "", ["abac", "aabc", "abc"]);
  add("backref", "(?:(a)|(ab)){2}c", "", ["abac", "aabc", "abc"]);
  add("backref", "(?:(a)?b){2}", "", ["abb", "bab", "bb", "abab"]);
  add("backref", "((a)|b)*\\2", "", ["ab", "aba", "aab", "b"]);
  add("backref", "(a*)+\\1", "", ["", "a", "aa", "aaa"]);
  add("backref", "(?:(a)|(b))*\\1\\2", "", ["ab", "ba", "a", "b", ""]);
  add("lookaround", "(?:(?=(a))a|b)*", "", ["ab", "ba", "a", "b", ""]);
  add("lookaround", "(?:(?!(a))b|(a))*", "", ["ba", "ab", "b", "a"]);
  add("lookaround", "(?<=((a)|b)+)c", "", ["abc", "bac", "ac", "bc"]);
  add("lookaround", "(?<=\\1)a(a)", "", ["aa", "a"]);
  add("lookaround", "(a)(?<=\\1)", "", ["a", "aa"]);
  add("lookaround", "(?=(?<=a)(b))b", "", ["ab", "cb"]);
  add("lookaround", "(?<=a(?=(b)))b", "", ["ab", "ac"]);
  add("annex-b", "[\\k](?<a>x)", "", ["kx"]);
  add("annex-b", "[\\k]", "", ["k"]);
  add("unicode-strings", "[\\p{Basic_Emoji}]", "iv", ["\u24C2\u24DC\u24C2\uFE0F\u24DC\uFE0F"]);

  // 14. Deterministic seeded differential fuzzer (combining groups, quantifiers,
  // lookaheads, lookbehinds, backrefs, modifiers, classes, v-sets, and assertions).
  let seed = 0x5EED1234 >>> 0;
  const rng = () => {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    return seed;
  };
  const pick = (arr) => arr[rng() % arr.length];

  const quantifiers = ["", "", "", "*", "*?", "+", "+?", "?", "??", "{0}", "{0,1}", "{0,2}", "{1,2}", "{1,3}?", "{2}"];
  const baseAtoms = [
    "a", "b", "A", ".", "[ab]", "[^a]", "\\d", "\\w", "\\s", "\\W",
    "^", "$", "\\b", "\\B", "",
  ];
  const vAtoms = [
    "a", "b", "A", ".", "[a-c]", "[^a]", "[[a-c]--[b]]", "[[a-c]&&[b-d]]",
    "[\\q{a|ab|}]", "[\\q{b|ab}]", "\\p{Ll}", "\\P{Ll}", "\\w", "\\W", "^", "$", "\\b",
  ];

  function genExpr(depth, state) {
    const numAlts = depth >= 3 ? 1 : 1 + (rng() % 3 === 0 ? 1 : 0);
    const alts = [];
    for (let a = 0; a < numAlts; a++) {
      const len = 1 + (rng() % (depth >= 2 ? 2 : 3));
      let seq = "";
      for (let t = 0; t < len; t++) {
        let atom;
        let canQuant = true;
        const r = rng() % 100;
        if (depth < 3 && r < 42) {
          const kind = rng() % 8;
          if (kind === 0 || kind === 1) {
            state.groups++;
            atom = "(" + genExpr(depth + 1, state) + ")";
          } else if (kind === 2) {
            atom = "(?:" + genExpr(depth + 1, state) + ")";
          } else if (kind === 3) {
            const mod = pick(["?i:", "?-i:", "?m:", "?-m:", "?s:", "?-s:", "?im-s:"]);
            atom = "(" + mod + genExpr(depth + 1, state) + ")";
          } else if (kind === 4) {
            atom = "(?=" + genExpr(depth + 1, state) + ")";
            canQuant = !state.unicode && (rng() % 3 === 0);
          } else if (kind === 5) {
            atom = "(?!" + genExpr(depth + 1, state) + ")";
            canQuant = !state.unicode && (rng() % 3 === 0);
          } else if (kind === 6) {
            atom = "(?<=" + genExpr(depth + 1, state) + ")";
            canQuant = false;
          } else {
            atom = "(?<!" + genExpr(depth + 1, state) + ")";
            canQuant = false;
          }
        } else if (state.groups > 0 && r < 54) {
          const g = 1 + (rng() % state.groups);
          atom = "\\" + g;
        } else {
          atom = pick(state.sets ? vAtoms : baseAtoms);
          if (atom === "^" || atom === "$" || atom === "\\b" || atom === "\\B" || atom === "") {
            canQuant = false;
          }
        }
        if (canQuant && depth < 3) {
          const q = pick(quantifiers);
          // Avoid deeply nested unbounded quantifiers that blow up V8 too
          if (depth <= 1 || q === "" || q === "?" || q === "??" || q === "{0,1}" || q === "{1,2}") {
            atom += q;
          }
        }
        seq += atom;
      }
      alts.push(seq);
    }
    return alts.join("|");
  }

  const fuzzFlags = ["", "i", "m", "im", "s", "u", "iu", "v", "iv", "ims"];
  const fuzzInputs = [
    "", "a", "ab", "aba", "aab", "aA\nb", "1aB_b", "a\nba", "bAb",
  ];

  for (let i = 0; i < 2000; i++) {
    const flg = pick(fuzzFlags);
    const state = {
      groups: 0,
      unicode: flg.includes("u") || flg.includes("v"),
      sets: flg.includes("v"),
    };
    const pat = genExpr(0, state);
    const inp = pick(fuzzInputs);
    addCase("gen:fuzz", pat, flg, inp);
  }
}

function evaluateWithV8(pattern, flags, input) {
  let re;
  try {
    re = new RegExp(pattern, flags);
  } catch (e) {
    const msg = String(e.message || e).replace(/[\t\r\n]/g, " ");
    // Normalize V8 error message to its short suffix for cleaner grouping
    const shortMsg = msg.includes(": ") ? msg.split(": ").pop() : msg;
    return `ERR\t${shortMsg}`;
  }

  // Count capturing groups and collect declared group names via `(?:pattern)|`.
  let groupCount = 0;
  let groupNamesHex = "";
  try {
    const probe = new RegExp(`(?:${pattern})|`, flags);
    const m = probe.exec("");
    groupCount = m ? m.length - 1 : 0;
    if (m && m.groups) {
      groupNamesHex = Object.keys(m.groups).map(encodeHexU16).join(",");
    }
  } catch {
    groupCount = 0;
  }

  // Construct sticky+indices version to query exact `match_at(input, idx)` at every start index.
  let dyFlags = flags;
  if (!dyFlags.includes("d")) dyFlags += "d";
  if (!dyFlags.includes("y")) dyFlags += "y";
  const matcher = new RegExp(pattern, dyFlags);

  // Test every start index for inputs up to 64 code units; for longer inputs, sample + end.
  const indices = [];
  if (input.length <= 64) {
    for (let idx = 0; idx <= input.length; idx++) indices.push(idx);
  } else {
    for (let idx = 0; idx < 48; idx++) indices.push(idx);
    for (let idx = input.length - 16; idx <= input.length; idx++) indices.push(idx);
  }

  const results = [];
  for (const idx of indices) {
    matcher.lastIndex = idx;
    const m = matcher.exec(input);
    if (m === null) {
      results.push(`${idx}=-`);
    } else {
      const spans = m.indices.map((pair) => (pair ? `${pair[0]}:${pair[1]}` : "_"));
      results.push(`${idx}=${spans.join(",")}`);
    }
  }
  return `OK\t${groupCount}\t${groupNamesHex}\t${results.join("|")}`;
}

function main() {
  const seen = new Set();
  const cases = [];

  const addCase = (source, pattern, flags, input) => {
    const key = `${flags}\0${pattern}\0${input}`;
    if (seen.has(key)) return;
    seen.add(key);
    cases.push({ source, pattern, flags, input });
  };

  harvestTest262(addCase);
  generateFeatureCases(addCase);

  if (emitOnly) {
    for (const c of cases) {
      const v8 = evaluateWithV8(c.pattern, c.flags, c.input);
      process.stdout.write(
        `CASE\t${c.source}\t${c.flags}\t${encodeHexU16(c.pattern)}\t${encodeHexU16(c.input)}\t${v8}\n`
      );
    }
    return;
  }

  const exeName = process.platform === "win32" ? "differential.exe" : "differential";
  const binPath = path.join(ENGINE_DIR, "target", "regexp", "release", "examples", exeName);

  if (!noBuild) {
    const build = spawnSync(
      "cargo",
      [
        "build",
        "--release",
        "-p",
        "feather-regexp",
        "--example",
        "differential",
        "--target-dir",
        "target/regexp",
        "-j",
        "4",
      ],
      { cwd: ENGINE_DIR, stdio: "inherit" }
    );
    if (build.status !== 0) {
      process.exit(build.status ?? 1);
    }
  }

  console.error(`Evaluating ${cases.length} cases against V8 (Node ${process.version}) and feather-regexp...`);

  const lines = [];
  for (const c of cases) {
    const v8 = evaluateWithV8(c.pattern, c.flags, c.input);
    lines.push(
      `CASE\t${c.source}\t${c.flags}\t${encodeHexU16(c.pattern)}\t${encodeHexU16(c.input)}\t${v8}`
    );
  }
  const payload = lines.join("\n") + "\n";

  const res = spawnSync(binPath, [], {
    cwd: ENGINE_DIR,
    input: payload,
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });

  if (res.stdout) process.stdout.write(res.stdout);
  if (res.stderr) process.stderr.write(res.stderr);
  process.exit(res.status ?? 1);
}

main();
