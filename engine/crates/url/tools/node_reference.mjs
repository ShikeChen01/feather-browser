// Writes pseudo-random URL test cases with the answers of Node's URL class
// (the Ada parser), in the format of urltestdata.json or setters_tests.json,
// for a differential run of the conformance example:
//
//   node crates/url/tools/node_reference.mjs urls 200000 1 > urls.json
//   node crates/url/tools/node_reference.mjs setters 100000 1 > setters.json
//   cargo run --release -p feather-url --target-dir target/url --example conformance -- \
//       --urls urls.json --setters setters.json
//
// Node is a second opinion, not the judge: it lags the standard and Unicode.
// See the crate README for the differences that are expected.

const [mode = "urls", countArg = "100000", seedArg = "1"] = process.argv.slice(2);
const count = Number(countArg);

let state = (Number(seedArg) * 2654435761) >>> 0 || 1;
function next() {
  state ^= state << 13; state >>>= 0;
  state ^= state >>> 17;
  state ^= state << 5; state >>>= 0;
  return state;
}
const below = (n) => next() % n;
const pick = (items) => items[below(items.length)];

const PIECES = [
  "http", "https", "file", "ws", "wss", "ftp", "blob", "data", "mailto", "javascript", "about",
  "web+demo", "x", ":", ":", "/", "/", "//", "///", "\\", "\\\\", "?", "#", "@", "@", "[", "]",
  "[::1]", "[1:2:3:4:5:6:7:8]", "[::ffff:1.2.3.4]", "::", ".", "..", "../", "./", "%2e",
  "%2E%2e", "%", "%4", "%41", "%zz", "%00", "%80", "%ff", "%C3%9F", "%E2%80%8D", " ", "\t",
  "\n", "\r", "\0", "\u001F", "\u007F", "\u0080", "\u00A0", "\u00AD", "a", "b", "C|", "c:", "z",
  "0", "1", "9", "0x", "0xFF", "08", "255", "256", "4294967296", "65535", "65536", "80", "443",
  "localhost", "example.com", "EXAMPLE", "\u00DF", "\u0130", "\u0300", "\u0338", "\u05D0",
  "\u0627", "\u0660", "\u094D", "\u200C", "\u200D", "\u3002", "\uFF0E", "\u2488", "\uAC00",
  "\u1100\u1161", "\uD7FF\uE000", "\uFDD0", "\uFFFD", "\uFFFE", "\u{10000}", "\u{1F600}",
  "\u{2F868}", "\u{E0001}", "\u{10FFFF}", "\u202E", "\uFEFF", "'", "\"", "<", ">", "`", "{", "}",
  "|", "^", "~", "!", "$", "&", "=", "+", ",", ";", "*", "(", ")", "_", "-",
];

const BASES = [
  "http://example.org/a/b?c#d",
  "https://user:pass@example.org:8443/a/b/",
  "file:///C:/dir/file",
  "file://host/share/",
  "file:///",
  "ws://example.org",
  "mailto:someone@example.org?subject=x",
  "data:text/plain,hello#frag",
  "web+demo://host:1/path/",
  "web+demo:/.//path/..//x",
  "web+demo:///x",
  "blob:https://example.org/uuid",
];

function text(maxPieces) {
  let out = "";
  const pieces = 1 + below(maxPieces);
  for (let i = 0; i < pieces; i++) {
    if (below(24) === 0) {
      let codePoint = below(0x110000);
      if (codePoint >= 0xD800 && codePoint <= 0xDFFF) codePoint = 0xFFFD;
      out += String.fromCodePoint(codePoint);
    } else {
      out += pick(PIECES);
    }
  }
  return out;
}

const FIELDS = ["href", "origin", "protocol", "username", "password", "host", "hostname", "port",
  "pathname", "search", "hash"];

if (mode === "urls") {
  const cases = [];
  for (let i = 0; i < count; i++) {
    const input = text(12);
    const base = i % 3 === 0 ? null : pick(BASES);
    let url = null;
    try { url = new URL(input, base ?? undefined); } catch {}
    if (url === null) {
      cases.push({ input, base, failure: true });
    } else {
      const expected = { input, base };
      for (const field of FIELDS) expected[field] = url[field];
      cases.push(expected);
    }
  }
  process.stdout.write(JSON.stringify(cases));
} else {
  const HREFS = BASES.concat([
    "http://example.org:8080/a?b#c", "https://[::1]/", "http://1.2.3.4/x", "ftp://u@h/",
    "wss://h:444/p?q", "web+demo:/only/path", "web+demo://h", "file://server/x?y#z",
    "javascript:alert(1)", "about:blank", "http://xn--fa-hia.de/",
  ]);
  const sections = {};
  for (const property of FIELDS) {
    if (property === "origin") continue;
    sections[property] = [];
    for (let i = 0; i < count / 10; i++) {
      const href = pick(HREFS);
      const new_value = below(20) === 0 ? "" : text(6);
      const url = new URL(href);
      try { url[property] = new_value; } catch {}
      const expected = {};
      for (const field of FIELDS) expected[field] = url[field];
      sections[property].push({ href, new_value, expected });
    }
  }
  process.stdout.write(JSON.stringify(sections));
}
