// Measures where the source code of Chromium (and the engines it pulls in)
// lives, from the public GitHub mirrors, without checking anything out.
//
//   node tools/chromium-size.mjs [out.json]
//
// Needs the GitHub CLI signed in (`gh auth token`) for the API rate limit.
// Sizes come from the git tree listings (bytes per file); lines are
// estimated from bytes with a ratio measured on a sample of real files.

import { execFileSync } from 'node:child_process';
import { writeFileSync } from 'node:fs';

const token = execFileSync('gh', ['auth', 'token'], { encoding: 'utf8' }).trim();
const headers = { authorization: `Bearer ${token}`, accept: 'application/vnd.github+json', 'user-agent': 'size-survey' };
let calls = 0;

async function api(path) {
  for (let attempt = 0; ; attempt++) {
    const response = await fetch('https://api.github.com' + path, { headers });
    calls++;
    if (response.ok) return response.json();
    if (attempt >= 4) throw new Error(`${response.status} for ${path}`);
    await new Promise((resolve) => setTimeout(resolve, 2000 * (attempt + 1)));
  }
}

const CODE = new Set(['cc', 'h', 'c', 'cpp', 'cxx', 'hpp', 'mm', 'm', 'java', 'kt', 'rs', 'swift', 'js', 'ts', 'tsx', 'mjs', 'py', 'idl', 'mojom', 'go', 'S', 'asm', 'tq']);
const TEST = /(^|\/)(tests?|testing|testdata|test_data|web_tests|fuzz|fuzzers?|fuzzing|mocks?|unittests?|perftests?|benchmarks?|test262|mjsunit|cctest|javatests|junit)(\/|$)|(_|-|\.)(unit|browser|api|perf|interactive_ui|fuzz|web|ui|eg|instrumentation)?tests?\.[a-z]+$|_(test|fuzzer|mock|testutil|test_util|test_utils|test_support|test_helper)s?\.[a-z]+$|Test\.(java|kt)$|(^|\/)(mock|fake|test)_[^/]*$/i;

// Every file is reported as { path, size }; trees too big for one listing
// are walked one directory at a time.
async function walk(repo, sha, prefix, visit) {
  const listing = await api(`/repos/${repo}/git/trees/${sha}?recursive=1`);
  if (!listing.truncated) {
    for (const entry of listing.tree) if (entry.type === 'blob') visit(prefix + entry.path, entry.size ?? 0);
    return;
  }
  const level = await api(`/repos/${repo}/git/trees/${sha}`);
  const jobs = [];
  for (const entry of level.tree) {
    if (entry.type === 'blob') visit(prefix + entry.path, entry.size ?? 0);
    else if (entry.type === 'tree') jobs.push(() => walk(repo, entry.sha, prefix + entry.path + '/', visit));
  }
  for (let i = 0; i < jobs.length; i += 8) await Promise.all(jobs.slice(i, i + 8).map((job) => job()));
}

// How a Chromium path is grouped in the report.
function bucket(path) {
  const parts = path.split('/');
  if (parts.length === 1) return '(top-level files)';
  if (parts[0] === 'third_party') return parts.length > 2 ? `third_party/${parts[1]}` : 'third_party';
  if (parts[0] === 'chrome' && parts.length > 2) return `chrome/${parts[1]}`;
  return parts[0];
}

const repos = [
  { repo: 'chromium/chromium', branch: 'main', group: bucket },
  { repo: 'v8/v8', branch: 'main', group: () => 'v8 (separate repository)' },
  { repo: 'google/skia', branch: 'main', group: () => 'skia (separate repository)' },
];

const buckets = new Map();
const samples = [];
for (const { repo, branch, group } of repos) {
  const head = await api(`/repos/${repo}/git/trees/${branch}`);
  await walk(repo, head.sha, '', (path, size) => {
    const ext = path.includes('.') ? path.slice(path.lastIndexOf('.') + 1) : '';
    if (!CODE.has(ext)) return;
    const name = group(path);
    const row = buckets.get(name) ?? { codeBytes: 0, testBytes: 0, files: 0 };
    buckets.set(name, row);
    row.files++;
    if (TEST.test(path)) row.testBytes += size;
    else row.codeBytes += size;
    if (size > 500 && size < 200000 && Math.random() < 0.0008) samples.push({ repo, branch, path, size });
  });
  console.error(`${repo}: listed (${calls} API calls so far)`);
}

// Bytes per line, measured on a random sample of the files just listed.
let sampleBytes = 0;
let sampleLines = 0;
for (const sample of samples.slice(0, 250)) {
  try {
    const response = await fetch(`https://raw.githubusercontent.com/${sample.repo}/${sample.branch}/${sample.path}`);
    if (!response.ok) continue;
    const text = await response.text();
    sampleBytes += Buffer.byteLength(text);
    sampleLines += text.split('\n').length;
  } catch {}
}
const bytesPerLine = sampleLines ? sampleBytes / sampleLines : 36;

const rows = [...buckets].map(([name, row]) => ({
  name,
  files: row.files,
  codeLines: Math.round(row.codeBytes / bytesPerLine),
  testLines: Math.round(row.testBytes / bytesPerLine),
}));
rows.sort((a, b) => b.codeLines + b.testLines - (a.codeLines + a.testLines));
const total = rows.reduce((sum, row) => ({ code: sum.code + row.codeLines, test: sum.test + row.testLines }), { code: 0, test: 0 });

const result = { measured: new Date().toISOString(), apiCalls: calls, bytesPerLine, sampledFiles: Math.min(samples.length, 250), total, rows };
if (process.argv[2]) writeFileSync(process.argv[2], JSON.stringify(result, null, 2));
console.log(`bytes per line ${bytesPerLine.toFixed(1)} (from ${result.sampledFiles} sampled files); ${calls} API calls`);
console.log(`TOTAL  code ${(total.code / 1e6).toFixed(1)}M lines, tests ${(total.test / 1e6).toFixed(1)}M lines`);
for (const row of rows.slice(0, 70)) {
  console.log(`${row.name.padEnd(44)} code ${(row.codeLines / 1e3).toFixed(0).padStart(7)}k  tests ${(row.testLines / 1e3).toFixed(0).padStart(7)}k`);
}
