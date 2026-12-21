// Honest Memory-vs-Performance Tradeoff Benchmark for Feather Browser v1.5.0.
//
// Measures real GPU-on vs --disable-gpu software tradeoffs across Chrome 159 and
// unified Feather Browser v1.5.0:
//   1. Heavy JS compute (150k prime sieve + 2,500-item JSON round-trip)
//   2. DOM mutation + forced layout reflow (3,000 nodes)
//   3. Canvas 2D sustained composited rendering (130 radial-gradient glowing orbs +
//      shadowBlur + blur filter + 'lighter' blending paced by requestAnimationFrame — zero getImageData!)
//   4. WebGL shader draw throughput (hardware GPU vs SwiftShader software)
//   5. Back/Forward navigation latency (BFCache on vs off)
//
// Usage (Node 22+, zero npm dependencies):
//   node tools/bench-tradeoffs.mjs --auto [--out docs/results/2026-12-21-tradeoffs.json]
//   node tools/bench-tradeoffs.mjs --cdp http://127.0.0.1:9222 --label "Custom"

import { spawn, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(__dirname, '..');

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const median = (arr) => {
  const s = [...arr].sort((a, b) => a - b);
  return s[Math.floor(s.length / 2)];
};
const round1 = (n) => (typeof n === 'number' && Number.isFinite(n) ? Math.round(n * 10) / 10 : null);

function findChrome() {
  const candidates = [
    process.env.CHROME_BIN,
    'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe',
    'C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe',
    join(process.env.LOCALAPPDATA ?? '', 'Google\\Chrome\\Application\\chrome.exe'),
    '/usr/bin/google-chrome',
    '/usr/bin/chromium',
    '/usr/bin/chromium-browser',
    '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
  ].filter(Boolean);
  return candidates.find((p) => existsSync(p)) ?? null;
}

function findFeather() {
  const candidates = [
    process.env.FEATHER_BIN,
    join(REPO_ROOT, 'target', 'release', 'feather.exe'),
    join(REPO_ROOT, 'dist', 'Feather', 'feather.exe'),
    join(REPO_ROOT, 'target', 'release', 'feather'),
  ].filter(Boolean);
  return candidates.find((p) => existsSync(p)) ?? null;
}

function connectCdp(wsUrl) {
  return new Promise((resolveConn, rejectConn) => {
    const ws = new WebSocket(wsUrl);
    const pending = new Map();
    let nextId = 0;
    const timer = setTimeout(() => {
      ws.close();
      rejectConn(new Error(`CDP connect timeout: ${wsUrl}`));
    }, 15_000);

    ws.onerror = () => {
      clearTimeout(timer);
      rejectConn(new Error(`CDP WebSocket error: ${wsUrl}`));
    };
    ws.onmessage = (ev) => {
      const msg = JSON.parse(String(ev.data));
      if (!msg.id) return;
      const entry = pending.get(msg.id);
      if (!entry) return;
      pending.delete(msg.id);
      clearTimeout(entry.timer);
      if (msg.error) entry.reject(new Error(msg.error.message ?? JSON.stringify(msg.error)));
      else entry.resolve(msg.result);
    };
    ws.onopen = () => {
      clearTimeout(timer);
      resolveConn({
        close() {
          try {
            ws.close();
          } catch {}
        },
        send(method, params = {}, timeoutMs = 45_000) {
          const id = ++nextId;
          return new Promise((res, rej) => {
            const t = setTimeout(() => {
              pending.delete(id);
              rej(new Error(`CDP timeout on ${method}`));
            }, timeoutMs);
            pending.set(id, { resolve: res, reject: rej, timer: t });
            ws.send(JSON.stringify({ id, method, params }));
          });
        },
        async evalJson(expression, timeoutMs = 45_000) {
          const reply = await this.send(
            'Runtime.evaluate',
            { expression: `(async function(){ ${expression} })().then(v => JSON.stringify(v))`, awaitPromise: true, returnByValue: true },
            timeoutMs,
          );
          if (reply.exceptionDetails) {
            throw new Error(
              reply.exceptionDetails.exception?.description ??
                reply.exceptionDetails.text ??
                'Runtime.evaluate exception',
            );
          }
          if (typeof reply.result?.value === 'string') return JSON.parse(reply.result.value);
          return reply.result?.value;
        },
      });
    };
  });
}

async function waitForCdp(baseUrl, timeoutMs = 20_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const res = await fetch(`${baseUrl}/json/list`);
      if (res.ok) {
        const list = await res.json();
        const target = list.find(
          (t) =>
            t.type === 'page' &&
            t.webSocketDebuggerUrl &&
            !/^(chrome|edge|devtools|chrome-extension):/.test(t.url ?? ''),
        );
        if (target) return target;
      }
    } catch {}
    await sleep(150);
  }
  throw new Error(`Timed out waiting for CDP page target at ${baseUrl}`);
}

function startFixtureServer() {
  const htmlCommon = (title, body) =>
    `<!doctype html><html><head><meta charset="utf-8"><title>${title}</title>
<style>
  body { font-family: sans-serif; margin: 16px; }
  .grid { display: flex; flex-wrap: wrap; gap: 4px; }
  .cell { width: 48px; height: 18px; border: 1px solid #cbd5e1; font-size: 11px; }
</style></head><body>${body}</body></html>`;

  const server = createServer((req, res) => {
    const url = req.url ?? '/';
    res.setHeader('Content-Type', 'text/html; charset=utf-8');
    res.setHeader('Cache-Control', 'public, max-age=60');
    if (url.startsWith('/page-a')) {
      const rows = Array.from({ length: 120 }, (_, i) => `<div class="cell">A-${i}</div>`).join('');
      res.end(
        htmlCommon(
          'Bench A',
          `<h1>Bench Page A</h1><canvas id="c2d" width="640" height="360"></canvas><canvas id="cgl" width="640" height="360"></canvas><div id="mount" class="grid">${rows}</div>`,
        ),
      );
      return;
    }
    if (url.startsWith('/page-b')) {
      const rows = Array.from({ length: 120 }, (_, i) => `<div class="cell">B-${i}</div>`).join('');
      res.end(htmlCommon('Bench B', `<h1>Bench Page B</h1><div class="grid">${rows}</div>`));
      return;
    }
    res.end(htmlCommon('Home', '<h1>Tradeoff Bench Ready</h1>'));
  });

  return new Promise((resolveSrv) => {
    server.listen(0, '127.0.0.1', () => {
      resolveSrv({
        url: `http://127.0.0.1:${server.address().port}`,
        close: () => new Promise((r) => server.close(() => r())),
      });
    });
  });
}

async function navigateAndWait(cdp, targetUrl) {
  const t0 = performance.now();
  await cdp.send('Page.navigate', { url: targetUrl });
  const deadline = Date.now() + 20_000;
  while (Date.now() < deadline) {
    try {
      const ready = await cdp.evalJson(
        `return { href: location.href, state: document.readyState, title: document.title };`,
        5000,
      );
      if (ready && ready.href.startsWith(targetUrl) && ready.state === 'complete') {
        return performance.now() - t0;
      }
    } catch {}
    await sleep(25);
  }
  throw new Error(`Navigation timed out: ${targetUrl}`);
}

async function runSuite(cdpBaseUrl, label, fixtureUrl) {
  const target = await waitForCdp(cdpBaseUrl);
  const cdp = await connectCdp(target.webSocketDebuggerUrl);
  try {
    await cdp.send('Page.enable').catch(() => {});
    await cdp.send('Runtime.enable').catch(() => {});

    const navAMs = await navigateAndWait(cdp, `${fixtureUrl}/page-a`);

    // 1. Heavy JS Compute: Prime sieve up to 150,000 + JSON round-trip (median of 3)
    const jsSieveRuns = [];
    const jsonRuns = [];
    for (let r = 0; r < 3; r++) {
      const res = await cdp.evalJson(`
        var t0 = performance.now();
        var n = 150000;
        var sieve = new Uint8Array(n + 1);
        var count = 0;
        for (var i = 2; i <= n; i++) {
          if (!sieve[i]) {
            count++;
            for (var j = i * i; j <= n; j += i) sieve[j] = 1;
          }
        }
        var sieveMs = performance.now() - t0;

        var payload = [];
        for (var k = 0; k < 2500; k++) {
          payload.push({ id: k, name: 'agent-item-' + k, tags: ['a', 'b', 'c'], score: k * 0.125 });
        }
        var t1 = performance.now();
        var s = JSON.stringify(payload);
        var parsed = JSON.parse(s);
        var jsonMs = performance.now() - t1;
        return { sieveMs: sieveMs, primes: count, jsonMs: jsonMs, len: parsed.length };
      `);
      jsSieveRuns.push(res.sieveMs);
      jsonRuns.push(res.jsonMs);
    }

    // 2. DOM Mutation + Forced Layout Reflow (3,000 elements)
    const domRuns = [];
    for (let r = 0; r < 3; r++) {
      const res = await cdp.evalJson(`
        var mount = document.getElementById('mount');
        var t0 = performance.now();
        mount.innerHTML = '';
        var frag = document.createDocumentFragment();
        for (var i = 0; i < 3000; i++) {
          var el = document.createElement('div');
          el.className = 'cell';
          el.textContent = 'N' + i;
          frag.appendChild(el);
        }
        mount.appendChild(frag);
        var rect = mount.lastChild.getBoundingClientRect();
        var ms = performance.now() - t0;
        return { ms: ms, bottom: rect.bottom };
      `);
      domRuns.push(res.ms);
    }

    // 3. Canvas 2D Heavy GPU Fill-Rate & Filter Stress (130 radial-gradient glowing orbs
    //    + shadowBlur + blur(2px) + 'lighter' compositing over real requestAnimationFrame — zero getImageData!)
    const canvas2d = await cdp.evalJson(`
      var c = document.getElementById('c2d');
      var ctx = c && c.getContext ? c.getContext('2d') : null;
      if (!ctx) return { supported: false };
      var grads = ['#10b981', '#38bdf8', '#f59e0b', '#a78bfa', '#f472b6'].map(function(col) {
        var g = ctx.createRadialGradient(0, 0, 1, 0, 0, 26);
        g.addColorStop(0, col);
        g.addColorStop(1, 'rgba(0,0,0,0)');
        return g;
      });
      var frames = 0;
      var t0 = performance.now();
      await new Promise(function(resolve) {
        function tick() {
          ctx.globalCompositeOperation = 'source-over';
          ctx.filter = 'none';
          ctx.shadowBlur = 0;
          ctx.fillStyle = '#070d1c';
          ctx.fillRect(0, 0, 640, 360);
          ctx.globalCompositeOperation = 'lighter';
          ctx.filter = 'blur(2px)';
          ctx.shadowBlur = 12;
          ctx.shadowColor = '#38bdf8';
          for (var i = 0; i < 130; i++) {
            var a = i * 0.21 + frames * 0.08;
            var r = 20 + (i * 7.3) % 165;
            var x = 320 + Math.cos(a) * r * 1.45;
            var y = 180 + Math.sin(a) * r * 0.85;
            ctx.save();
            ctx.translate(x, y);
            ctx.fillStyle = grads[i % grads.length];
            ctx.beginPath();
            ctx.arc(0, 0, 24, 0, Math.PI * 2);
            ctx.fill();
            ctx.restore();
          }
          frames++;
          if ((performance.now() - t0 >= 1500 && frames >= 6) || frames >= 120) return resolve();
          requestAnimationFrame(tick);
        }
        requestAnimationFrame(tick);
      });
      var totalMs = performance.now() - t0;
      return { supported: true, frames: frames, totalMs: totalMs, msPerFrame: totalMs / frames, fps: (frames * 1000) / totalMs };
    `);

    // 4. WebGL GPU Shader Draw Stress (30 frames x heavy fragment shader + readPixels sync)
    const webgl = await cdp.evalJson(`
      var c = document.getElementById('cgl');
      var gl = null;
      try { gl = c && c.getContext ? (c.getContext('webgl2') || c.getContext('webgl')) : null; } catch (e) {}
      if (!gl) return { supported: false, renderer: null };
      var dbg = gl.getExtension('WEBGL_debug_renderer_info');
      var renderer = dbg ? gl.getParameter(dbg.UNMASKED_RENDERER_WEBGL) : gl.getParameter(gl.RENDERER);

      var vs = gl.createShader(gl.VERTEX_SHADER);
      gl.shaderSource(vs, 'attribute vec2 p; void main(){ gl_Position = vec4(p, 0.0, 1.0); }');
      gl.compileShader(vs);
      var fs = gl.createShader(gl.FRAGMENT_SHADER);
      gl.shaderSource(fs, 'precision mediump float; uniform float u; void main(){ vec2 z = gl_FragCoord.xy / vec2(640.0, 360.0); float acc = 0.0; for (int i = 0; i < 64; i++) { acc += sin(z.x * 12.0 + float(i) * 0.1 + u) * cos(z.y * 12.0 - u); } gl_FragColor = vec4(abs(acc) * 0.05, z.x, z.y, 1.0); }');
      gl.compileShader(fs);
      var prog = gl.createProgram();
      gl.attachShader(prog, vs);
      gl.attachShader(prog, fs);
      gl.linkProgram(prog);
      gl.useProgram(prog);

      var buf = gl.createBuffer();
      gl.bindBuffer(gl.ARRAY_BUFFER, buf);
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1,-1, 1,-1, -1,1, -1,1, 1,-1, 1,1]), gl.STATIC_DRAW);
      var loc = gl.getAttribLocation(prog, 'p');
      gl.enableVertexAttribArray(loc);
      gl.vertexAttribPointer(loc, 2, gl.FLOAT, false, 0, 0);
      var uLoc = gl.getUniformLocation(prog, 'u');

      var px = new Uint8Array(4);
      var frames = 30;
      var t0 = performance.now();
      for (var f = 0; f < frames; f++) {
        gl.uniform1f(uLoc, f * 0.1);
        gl.drawArrays(gl.TRIANGLES, 0, 6);
        gl.readPixels(320, 180, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px);
      }
      var totalMs = performance.now() - t0;
      return { supported: true, renderer: String(renderer), frames: frames, totalMs: totalMs, msPerFrame: totalMs / frames, fps: (frames * 1000) / totalMs };
    `);

    // 5. Back / Forward Navigation Latency (BFCache on vs off)
    await navigateAndWait(cdp, `${fixtureUrl}/page-b`);
    const backStart = performance.now();
    await cdp.evalJson(`history.back(); return true;`);
    let backMs = null;
    {
      const deadline = Date.now() + 10_000;
      while (Date.now() < deadline) {
        try {
          const st = await cdp.evalJson(`return { href: location.href, ready: document.readyState };`, 3000);
          if (st.href.includes('/page-a') && st.ready === 'complete') {
            backMs = performance.now() - backStart;
            break;
          }
        } catch {}
        await sleep(10);
      }
    }

    return {
      label,
      nav_cold_ms: round1(navAMs),
      js_sieve_150k_ms: round1(median(jsSieveRuns)),
      js_json_2500_ms: round1(median(jsonRuns)),
      dom_3000_reflow_ms: round1(median(domRuns)),
      canvas2d_ms_per_frame: canvas2d.supported ? round1(canvas2d.msPerFrame) : null,
      canvas2d_fps: canvas2d.supported ? round1(canvas2d.fps) : null,
      canvas2d_frames: canvas2d.supported ? canvas2d.frames : null,
      webgl_supported: Boolean(webgl.supported),
      webgl_renderer: webgl.renderer ?? null,
      webgl_30f_ms: webgl.supported ? round1(webgl.totalMs) : null,
      webgl_fps: webgl.supported ? round1(webgl.fps) : null,
      history_back_ms: round1(backMs),
    };
  } finally {
    cdp.close();
  }
}

async function runManaged({ label, exe, args, env = {}, port, fixtureUrl }) {
  const child = spawn(exe, args, {
    env: { ...process.env, ...env },
    stdio: ['ignore', 'ignore', 'pipe'],
    windowsHide: true,
  });
  let stderr = '';
  child.stderr.on('data', (d) => {
    stderr += d.toString();
  });
  try {
    return await runSuite(`http://127.0.0.1:${port}`, label, fixtureUrl);
  } catch (err) {
    return { label, error: `${err.message}${stderr ? ` | stderr: ${stderr.slice(0, 300)}` : ''}` };
  } finally {
    try {
      if (process.platform === 'win32' && child.pid) {
        spawnSync('taskkill', ['/T', '/F', '/PID', String(child.pid)], { stdio: 'ignore' });
      } else {
        child.kill();
      }
    } catch {}
    await sleep(450);
  }
}

async function main() {
  const args = process.argv.slice(2);
  const outIdx = args.indexOf('--out');
  const outPath = outIdx >= 0 ? args[outIdx + 1] : null;
  const cdpIdx = args.indexOf('--cdp');

  const fixture = await startFixtureServer();
  const results = [];
  const tempDirs = [];

  try {
    if (cdpIdx >= 0) {
      const baseUrl = args[cdpIdx + 1];
      const lblIdx = args.indexOf('--label');
      const label = lblIdx >= 0 ? args[lblIdx + 1] : baseUrl;
      results.push(await runSuite(baseUrl, label, fixture.url));
    } else {
      const chrome = findChrome();
      const feather = findFeather();

      if (chrome) {
        const d1 = mkdtempSync(join(tmpdir(), 'feather-bench-chrome-gpu-'));
        tempDirs.push(d1);
        results.push(
          await runManaged({
            label: 'Chrome (headless, GPU on)',
            exe: chrome,
            args: [
              '--headless=new',
              '--remote-debugging-port=19401',
              '--no-first-run',
              '--no-default-browser-check',
              `--user-data-dir=${d1}`,
              'about:blank',
            ],
            port: 19401,
            fixtureUrl: fixture.url,
          }),
        );

        const d2 = mkdtempSync(join(tmpdir(), 'feather-bench-chrome-nogpu-'));
        tempDirs.push(d2);
        results.push(
          await runManaged({
            label: 'Chrome 159 (headless, --disable-gpu + --optimize-for-size)',
            exe: chrome,
            args: [
              '--headless=new',
              '--disable-gpu',
              '--enable-unsafe-swiftshader',
              '--js-flags=--optimize-for-size',
              '--disable-features=BackForwardCache,SpareRendererForSitePerProcess,Prerender2',
              '--remote-debugging-port=19402',
              '--no-first-run',
              '--no-default-browser-check',
              `--user-data-dir=${d2}`,
              'about:blank',
            ],
            port: 19402,
            fixtureUrl: fixture.url,
          }),
        );
      } else {
        console.error('WARN: Chrome not found; skipping Chrome baselines');
      }

      if (feather) {
        if (process.platform === 'win32') {
          const d3 = mkdtempSync(join(tmpdir(), 'feather-bench-v15-gpu-'));
          tempDirs.push(d3);
          results.push(
            await runManaged({
              label: 'Feather Browser v1.5.0 (headless, GPU on — Default)',
              exe: feather,
              args: ['--headless', '--remote-debugging-port', '19403', '--data-dir', d3],
              env: { FEATHER_DATA_DIR: d3 },
              port: 19403,
              fixtureUrl: fixture.url,
            }),
          );

          const d4 = mkdtempSync(join(tmpdir(), 'feather-bench-v15-nogpu-'));
          tempDirs.push(d4);
          results.push(
            await runManaged({
              label: 'Feather Browser v1.5.0 (headless, --disable-gpu + --optimize-for-size)',
              exe: feather,
              args: ['--headless', '--remote-debugging-port', '19404', '--data-dir', d4],
              env: {
                FEATHER_DATA_DIR: d4,
                WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '--disable-gpu --enable-unsafe-swiftshader --js-flags=--optimize-for-size',
              },
              port: 19404,
              fixtureUrl: fixture.url,
            }),
          );
        } else {
          const d3 = mkdtempSync(join(tmpdir(), 'feather-bench-unix-'));
          tempDirs.push(d3);
          results.push(
            await runManaged({
              label: 'Feather Browser v1.5.0 (Unix headless)',
              exe: feather,
              args: ['--headless', '--remote-debugging-port', '19403', '--data-dir', d3],
              port: 19403,
              fixtureUrl: fixture.url,
            }),
          );
        }
      } else {
        console.error('WARN: Feather binary not found; build release first');
      }
    }

    const report = {
      timestamp: new Date().toISOString(),
      platform: `${process.platform}-${process.arch}`,
      node: process.version,
      results,
    };
    console.log(JSON.stringify(report, null, 2));
    if (outPath) {
      mkdirSync(dirname(resolve(outPath)), { recursive: true });
      writeFileSync(resolve(outPath), JSON.stringify(report, null, 2) + '\n', 'utf8');
      console.error(`Wrote ${outPath}`);
    }
  } finally {
    await fixture.close();
    for (const d of tempDirs) {
      try {
        rmSync(d, { recursive: true, force: true });
      } catch {}
    }
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
