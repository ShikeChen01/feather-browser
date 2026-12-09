// Downloads the public conformance suites listed in suites.json, each at the
// exact commit recorded there, into this folder.
//
//   node engine/conformance/fetch.mjs            # the small suites
//   node engine/conformance/fetch.mjs test262    # also a named optional one
//   node engine/conformance/fetch.mjs wpt-css2 wpt-features   # the reference tests
//
// A suite with `paths` is a sparse, blob-less checkout of one commit: only
// those folders (or single files) of the repository reach the disk.
// `wpt-features` holds css-flexbox, css-grid, css-backgrounds and
// css-transforms for feather-reftest, and dom, html/canvas,
// html/semantics/forms, uievents, fetch, content-security-policy and
// subresource-integrity for the work on JavaScript in pages, at the commit
// wpt-css2 uses.
//
// The suites are other projects' test data: read them, never edit them.

import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const wanted = new Set(process.argv.slice(2));

function git(cwd, args, { quiet = false } = {}) {
  const stdio = ['ignore', 'pipe', quiet ? 'ignore' : 'inherit'];
  return execFileSync('git', args, { cwd, stdio, encoding: 'utf8' }).trim();
}

// A suite published as an archive instead of a repository: downloaded once,
// checked against the recorded SHA-256, and unpacked into its folder.
function fetchArchive(suite, dir) {
  const marker = path.join(dir, '.fetched');
  if (existsSync(marker) && readFileSync(marker, 'utf8').trim() === suite.sha256) return;
  rmSync(dir, { recursive: true, force: true });
  mkdirSync(dir, { recursive: true });
  const archive = path.join(dir, path.basename(new URL(suite.archive).pathname));
  // curl uses the certificates Windows trusts; Node's own list may not
  // include those of a company proxy.
  execFileSync('curl', ['--fail', '--silent', '--show-error', '--location', '--output', archive, suite.archive], {
    stdio: 'inherit',
  });
  const sha256 = createHash('sha256').update(readFileSync(archive)).digest('hex');
  if (sha256 !== suite.sha256) {
    rmSync(dir, { recursive: true, force: true });
    throw new Error(`${suite.name}: the download has SHA-256 ${sha256}, not ${suite.sha256}`);
  }
  // Relative names keep any tar from reading "C:" as a remote host.
  execFileSync('tar', ['-xzf', path.basename(archive)], { cwd: dir, stdio: 'inherit' });
  rmSync(archive);
  writeFileSync(marker, suite.sha256 + '\n');
}

for (const suite of JSON.parse(readFileSync(path.join(here, 'suites.json'), 'utf8'))) {
  if (suite.optional && !wanted.has(suite.name)) continue;
  const dir = path.join(here, suite.name);
  if (suite.archive) {
    fetchArchive(suite, dir);
    console.log(`${suite.name} (${suite.sha256.slice(0, 12)}): ${suite.what}`);
    continue;
  }
  if (!existsSync(path.join(dir, '.git'))) {
    mkdirSync(dir, { recursive: true });
    git(dir, ['init', '--quiet']);
    git(dir, ['remote', 'add', 'origin', suite.url]);
    // Test data must reach the disk byte for byte: no line-ending conversion.
    git(dir, ['config', 'core.autocrlf', 'false']);
  }
  // A suite may name the only folders it needs from a large repository.
  // Set on every run, so that a folder added to the list later arrives too.
  if (suite.paths) git(dir, ['sparse-checkout', 'set', '--no-cone', ...suite.paths]);
  let head = '';
  try {
    head = git(dir, ['rev-parse', 'HEAD'], { quiet: true });
  } catch {
    // Nothing checked out yet.
  }
  if (head !== suite.commit) {
    const partial = suite.paths ? ['--filter=blob:none'] : [];
    git(dir, ['fetch', '--quiet', '--depth', '1', ...partial, 'origin', suite.commit]);
    git(dir, ['-c', 'advice.detachedHead=false', 'checkout', '--quiet', 'FETCH_HEAD']);
  }
  console.log(`${suite.name} at ${git(dir, ['rev-parse', '--short', 'HEAD'])}: ${suite.what}`);
}
