// Differential check: does this parser accept exactly what the JavaScript
// engine inside Node accepts? Not part of `cargo test`; a development aid.
//
//   cargo build -p feather-js --release --example verdict --target-dir target/js
//   node crates/js/harness/differential.mjs prefix            every prefix of every suite file
//   node crates/js/harness/differential.mjs mutate [rounds]   token-level mutations of suite files
//   node crates/js/harness/differential.mjs regex [count]     random regular expression literals
//   node crates/js/harness/differential.mjs corpus <dir>      every .js/.mjs/.cjs file under <dir>,
//                                                             as a script and as a module
//
// Options: --verdict <path to the verdict executable>, --show <n> differences (default 40).
// The differences that are expected are listed in the crate README.

import vm from 'node:vm';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';

const here = path.dirname(new URL(import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, '$1'));
const engine = path.resolve(here, '../../..');

// ---- child: reference verdicts ------------------------------------------
// The host can abort on some inputs, so verdicts are produced by a child
// process that is restarted after the case that killed it.
if (process.argv[2] === '--judge') {
  const [casesPath, refPath, start] = process.argv.slice(3);
  const cases = JSON.parse(fs.readFileSync(casesPath, 'utf8'));
  const fd = fs.openSync(refPath, 'a');
  for (let i = Number(start); i < cases.length; i++) {
    let verdict = '1';
    try {
      if (cases[i].module) new vm.SourceTextModule(cases[i].source);
      else new vm.Script(cases[i].source);
    } catch (e) {
      verdict = e instanceof SyntaxError ? '0' : '?';
    }
    fs.writeSync(fd, verdict + '\n');
  }
  process.exit(0);
}

// ---- arguments ----------------------------------------------------------
const args = process.argv.slice(2);
function option(name, fallback) {
  const at = args.indexOf(name);
  return at < 0 ? fallback : args.splice(at, 2)[1];
}
const exe = process.platform === 'win32' ? 'verdict.exe' : 'verdict';
const verdictPath = option('--verdict', path.join(engine, 'target/js/release/examples', exe));
const show = Number(option('--show', 40));
const [mode, parameter] = args;
if (!['prefix', 'mutate', 'regex', 'corpus'].includes(mode) || (mode === 'corpus' && !parameter)) {
  console.error('usage: differential.mjs prefix | mutate [rounds] | regex [count] | corpus <dir>');
  process.exit(2);
}
if (!fs.existsSync(verdictPath)) {
  console.error(`${verdictPath} not found; build it first:`);
  console.error('  cargo build -p feather-js --release --example verdict --target-dir target/js');
  process.exit(2);
}

// Deterministic generator, so that a run can be repeated.
let seed = 0x9e3779b9;
function random(n) {
  seed ^= seed << 13; seed >>>= 0;
  seed ^= seed >>> 17;
  seed ^= seed << 5; seed >>>= 0;
  return seed % n;
}

const cases = [];
const seen = new Set();
function add(source, module) {
  const key = (module ? 'M' : 'S') + source;
  if (!seen.has(key)) {
    seen.add(key);
    cases.push({ source, module });
  }
}

function suiteFiles() {
  const suite = path.join(engine, 'conformance/test262-parser-tests');
  const files = [];
  for (const folder of ['pass', 'pass-explicit', 'fail', 'early']) {
    for (const name of fs.readdirSync(path.join(suite, folder)).sort()) {
      if (name.endsWith('.js')) {
        const text = new TextDecoder('utf-8').decode(fs.readFileSync(path.join(suite, folder, name)));
        files.push({ text, module: name.endsWith('.module.js') });
      }
    }
  }
  return files;
}

// ---- case generation ----------------------------------------------------
if (mode === 'prefix') {
  for (const file of suiteFiles()) {
    let prefix = '';
    for (const c of file.text) {
      add(prefix, file.module);
      prefix += c;
    }
    add(prefix, file.module);
  }
} else if (mode === 'mutate') {
  const vocabulary = [
    'a', 'b', '0', '1', "'s'", '`t`', '/r/', '(', ')', '[', ']', '{', '}', ',', ';', ':', '.', '?.', '...', '=>', '=',
    '+', '-', '*', '**', '/', '%', '++', '--', '!', '~', '&&', '||', '??', '?', '<', '>', '==', '+=', '??=', '&&=',
    'var', 'let', 'const', 'function', 'function*', 'async', 'await', 'yield', 'class', 'extends', 'super', 'static',
    'new', 'new.target', 'delete', 'typeof', 'void', 'in', 'of', 'instanceof', 'if', 'else', 'for', 'while', 'do',
    'break', 'continue', 'return', 'throw', 'try', 'catch', 'finally', 'switch', 'case', 'default', 'with', 'this',
    'null', 'true', 'import', 'export', 'from', 'as', 'get', 'set', '#p', 'eval', 'arguments', '\n', ' ', '1n', '0.5',
    '"use strict";', 'x:', '${', '`', "'", '"', '\\u0061', '@', '#', '(a)', '{}', '[]', '()', 'a.b', 'a()', 'x=1',
    '__proto__:1', 'constructor', 'prototype', 'static{}', '#p in a', 'for await', 'import.meta', "import('m')",
    'enum', 'implements', 'interface', 'package', 'private', 'protected', 'public', '<!--', '-->', '/*', '*/', '//',
    '010', '08', '\\', 'u{61}', '1_0', '.5', '0x1', '0b1', '0o7', '1e3', 'async function', 'async()=>{}', '()=>{}',
    'a=>a', '...a',
  ];
  const token = /\s+|[A-Za-z_$][\w$]*|\d[\w.]*|\*\*=?|\?\?=?|\?\.|=>|\.\.\.|[-+*/%&|^<>=!]=?=?|&&=?|\|\|=?|<<=?|>>>?=?|\+\+|--|./gsu;
  const rounds = Number(parameter || 8);
  for (const file of suiteFiles()) {
    const tokens = file.text.match(token) || [];
    for (let round = 0; round < rounds; round++) {
      const t = tokens.slice();
      for (let edits = 1 + random(2); edits > 0; edits--) {
        const at = random(t.length + 1);
        const word = vocabulary[random(vocabulary.length)];
        switch (random(6)) {
          case 0: t.splice(at, 1); break;
          case 1: t.splice(at, 0, word); break;
          case 2: t.splice(at, 1, word); break;
          case 3: if (at + 1 < t.length) [t[at], t[at + 1]] = [t[at + 1], t[at]]; break;
          case 4: if (at < t.length) t.splice(at, 0, t[at]); break;
          default: t.splice(at, 0, ' ', word, ' '); break;
        }
      }
      const text = t.join('');
      add(text, file.module);
      // The other goal and strict mode find more.
      if (round === 0) add(text, !file.module);
      if (round === 1 && !file.module) add('"use strict";' + text, false);
    }
  }
} else if (mode === 'regex') {
  const pieces = String.raw`a b c 0 1 9 - ^ $ . * + ? *? +? ?? { } {1} {1,} {1,2} {2,1} {,2} {a} {1 ( ) (?: (?= (?! (?<= (?<! (?<n> (?<m> (?<n (?< (?<> (?i: (?-i: (?i-s: (?i-i: (?ii: (?-: (? | [ ] [^ [a-z] [z-a] [\d-a] [a-\d] [\w-\w] [-a] [a-] [] [^] \d \D \w \W \s \S \b \B \0 \00 \1 \2 \9 \10 \k \k<n> \k<m> \k<x> \k< \c \ca \cA \c1 \c_ \x \x4 \x41 \u \u0 A \uD83D \uDE00 😀 \u{ \u{} \u{41} \u{10FFFF} \u{110000} \u{1F600} \p \P \p{ \p{L} \p{Lu} \P{L} \p{Script=Greek} \p{sc=Grek} \p{General_Category=Lu} \p{gc=L} \p{ASCII} \p{Any} \p{RGI_Emoji} \p{Foo} \p{L=} \p{=L} \p{Script=} \p{Script} \p{Lu}} \- \/ \\ \^ \$ \. \* \+ \? \( \) \[ \] \{ \} \| \a \e \z \q \_ \! \% \& \, \: \; \< \= \> \@ \` \~ \# && -- [a&&b] [a--b] [[a]] [\q{abc}] [\q{a|b}] \q{ab} [a&&&b] [a&&] [&&a] [a-b--c] [a--b&&c] [(] [)] [{] [}] [/] [|] [!!] [##] [a!b] [~~] [&] [-] [^-] é 𝒳 😀 , : = < > ! # % & ~ _ " ' n m x`.split(' ').filter(Boolean);
  const flags = ['', '', 'u', 'u', 'v', 'v', 'i', 'giu', 'dgimsy', 'sv', 'uv', 'gg', 'x'];
  for (let count = Number(parameter || 90000); count > 0; count--) {
    let body = '';
    for (let n = 1 + random(7); n > 0; n--) body += pieces[random(pieces.length)];
    add(`/${body}/${flags[random(flags.length)]}`, false);
  }
} else {
  const walk = (dir) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (/\.(js|mjs|cjs)$/.test(entry.name)) {
        let text;
        try {
          text = new TextDecoder('utf-8', { fatal: true }).decode(fs.readFileSync(full));
        } catch {
          continue;
        }
        add(text, false);
        add(text, true);
      }
    }
  };
  walk(parameter);
}

// ---- verdicts -----------------------------------------------------------
const work = fs.mkdtempSync(path.join(os.tmpdir(), 'feather-js-differential-'));
const casesPath = path.join(work, 'cases.json');
const binPath = path.join(work, 'cases.bin');
const refPath = path.join(work, 'reference.txt');
fs.writeFileSync(casesPath, JSON.stringify(cases));
const records = [];
for (const c of cases) {
  const bytes = Buffer.from(c.source, 'utf8');
  records.push(Buffer.from(`${c.module ? 'M' : 'S'} ${bytes.length}\n`), bytes, Buffer.from('\n'));
}
fs.writeFileSync(binPath, Buffer.concat(records));

fs.writeFileSync(refPath, '');
let aborted = 0;
for (;;) {
  const done = fs.statSync(refPath).size / 2;
  if (done >= cases.length) break;
  const child = spawnSync(
    process.execPath,
    ['--experimental-vm-modules', '--no-warnings', process.argv[1], '--judge', casesPath, refPath, String(done)],
    { stdio: 'ignore' },
  );
  if (fs.statSync(refPath).size / 2 < cases.length && child.status !== 0) {
    fs.appendFileSync(refPath, '?\n');
    aborted++;
  }
}
const reference = fs.readFileSync(refPath, 'utf8').split('\n');
const ours = spawnSync(verdictPath, [binPath], { encoding: 'utf8', maxBuffer: 4 * cases.length + 1024 });
if (ours.status !== 0) {
  console.error(`the verdict executable failed (status ${ours.status}): ${ours.stderr}`);
  process.exit(2);
}
const mine = ours.stdout.split('\n');
fs.rmSync(work, { recursive: true, force: true });

// ---- comparison ---------------------------------------------------------
const acceptedOnlyHere = [];
const rejectedOnlyHere = [];
for (let i = 0; i < cases.length; i++) {
  if (reference[i] === '?' || reference[i] === mine[i]) continue;
  (mine[i] === '1' ? acceptedOnlyHere : rejectedOnlyHere).push(cases[i]);
}
console.log(
  `${cases.length} cases against Node ${process.version}: ${acceptedOnlyHere.length} accepted only here, ` +
    `${rejectedOnlyHere.length} rejected only here, ${aborted} aborted the reference host`,
);
for (const [label, group] of [['accepted only here', acceptedOnlyHere], ['rejected only here', rejectedOnlyHere]]) {
  group.sort((a, b) => a.source.length - b.source.length);
  for (const c of group.slice(0, show)) {
    console.log(`${label} (${c.module ? 'module' : 'script'}): ${JSON.stringify(c.source).slice(0, 160)}`);
  }
  if (group.length > show) console.log(`... and ${group.length - show} more ${label}`);
}
