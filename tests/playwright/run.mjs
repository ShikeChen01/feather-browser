// Runs Playwright's own page tests against Feather and prints a table.
//
//   node tests/playwright/run.mjs [playwright test arguments]
//   node tests/playwright/run.mjs page-goto.spec.ts page-click.spec.ts
//
// Needs a built checkout of https://github.com/microsoft/playwright in
// third_party/playwright (git clone --depth 1, npm ci, npm run build) and a
// release build of Feather. Set FEATHER_TEST_WINDOW="x,y" to choose where
// the browser window opens.

import { spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.join(here, '..', '..');
const playwright = path.join(root, 'third_party', 'playwright');
const harness = path.join(playwright, 'tests', 'feather');
const report = path.join(root, 'target', 'playwright-report.json');

if (!existsSync(path.join(playwright, 'packages', 'playwright-core', 'lib'))) {
  console.error('third_party/playwright is missing or not built; see the top of this file.');
  process.exit(2);
}

// Put the harness inside the checkout, where its relative imports resolve.
mkdirSync(harness, { recursive: true });
for (const file of ['featherTest.ts', 'playwright.config.ts'])
  copyFileSync(path.join(here, file), path.join(harness, file));
for (const file of ['feather.spec.ts']) {
  if (existsSync(path.join(here, file)))
    copyFileSync(path.join(here, file), path.join(harness, file));
}

// Teach the page tests about the "feather" implementation (two lines).
const pageTest = path.join(playwright, 'tests', 'page', 'pageTest.ts');
const source = readFileSync(pageTest, 'utf8');
if (!source.includes("PWPAGE_IMPL === 'feather'")) {
  const anchor = 'export const test = impl;';
  if (!source.includes(anchor))
    throw new Error('tests/page/pageTest.ts no longer has the expected shape');
  writeFileSync(pageTest, source.replace(anchor,
      "if (process.env.PWPAGE_IMPL === 'feather')\n  impl = require('../feather/featherTest').featherTest;\n\n" + anchor));
}

const args = process.argv.slice(2);
const run = spawnSync(process.execPath, [
  path.join(playwright, 'packages', 'playwright-test', 'cli.js'), 'test',
  '--config', path.join(harness, 'playwright.config.ts'),
  ...(args.some(arg => arg.startsWith('--project')) ? [] : ['--project=feather-page']),
  ...args,
], {
  cwd: playwright,
  stdio: ['ignore', 'ignore', 'inherit'],
  env: {
    ...process.env,
    FEATHER_PW_REPORT: report,
    FEATHER_PW_OUTPUT: path.join(root, 'target', 'playwright-results'),
  },
});

if (!existsSync(report)) {
  console.error('Playwright wrote no report (exit code ' + run.status + ').');
  process.exit(run.status ?? 1);
}

// One line per spec file, then the failures.
const rows = new Map();
const failures = [];
const visit = (suite, file) => {
  for (const child of suite.suites ?? [])
    visit(child, child.file ?? file);
  for (const spec of suite.specs ?? []) {
    for (const test of spec.tests) {
      const row = rows.get(file) ?? { passed: 0, failed: 0, skipped: 0 };
      rows.set(file, row);
      const outcome = test.status === 'skipped' ? 'skipped' : test.status === 'expected' ? 'passed' : 'failed';
      row[outcome]++;
      if (outcome === 'failed') {
        const error = test.results.at(-1)?.error?.message ?? test.results.at(-1)?.status ?? '';
        failures.push({ file, title: spec.title, error: error.replace(/\u001b\[[0-9;]*m/g, '').split('\n')[0].slice(0, 160) });
      }
    }
  }
};
const data = JSON.parse(readFileSync(report, 'utf8'));
for (const suite of data.suites ?? [])
  visit(suite, suite.file);

const total = { passed: 0, failed: 0, skipped: 0 };
console.log('spec file'.padEnd(46) + 'passed  failed  skipped');
for (const [file, row] of [...rows].sort()) {
  console.log(path.basename(file).padEnd(46) + String(row.passed).padStart(6) + String(row.failed).padStart(8) + String(row.skipped).padStart(9));
  for (const key of Object.keys(total))
    total[key] += row[key];
}
console.log('TOTAL'.padEnd(46) + String(total.passed).padStart(6) + String(total.failed).padStart(8) + String(total.skipped).padStart(9));
const ran = total.passed + total.failed;
if (ran)
  console.log(`pass rate of tests that ran: ${(100 * total.passed / ran).toFixed(1)}%`);
if (failures.length) {
  console.log('\nfailures:');
  for (const failure of failures)
    console.log(`- ${path.basename(failure.file)}: ${failure.title}\n    ${failure.error}`);
}
writeFileSync(path.join(root, 'target', 'playwright-summary.json'), JSON.stringify({ total, rows: Object.fromEntries(rows), failures }, null, 2));
process.exit(total.failed ? 1 : 0);
