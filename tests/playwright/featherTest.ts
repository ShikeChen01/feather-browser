// Runs Playwright's own page tests (tests/page in the Playwright repository)
// against Feather. Copied into <playwright>/tests/feather by run.mjs.
//
// One Feather process per worker, driven over its DevTools Protocol port.
// Every test gets a fresh Feather tab, which is closed again afterwards.

import childProcess from 'child_process';
import fs from 'fs';
import os from 'os';
import path from 'path';
import type { Browser, BrowserContext, Page } from 'playwright';
import { baseTest } from '../config/baseTest';
import type { TraceViewerFixtures } from '../config/traceViewerFixtures';
import { traceViewerFixtures } from '../config/traceViewerFixtures';
import type { PageTestFixtures, PageWorkerFixtures } from '../page/pageTestApi';

export { expect, selectors } from '@playwright/test';

export type FeatherApp = {
  browser: Browser;
  context: BrowserContext;
  dataDir: string;
  /** Opens a new content tab over CDP (`Target.createTarget`) and returns its page. */
  newTab: () => Promise<Page>;
  /** Exposed content tab pages (Feather's toolbar is isolated and never exposed over CDP). */
  tabs: () => Page[];
};

type FeatherWorkerFixtures = PageWorkerFixtures & {
  /** Extra keys for Feather's config.json. */
  featherConfig: Record<string, unknown>;
  feather: FeatherApp;
};

const WINDOWS = process.platform === 'win32';
const FEATHER_EXE = process.env.FEATHER_EXE
  ?? path.join(__dirname, '..', '..', '..', '..', 'target', 'release', WINDOWS ? 'feather.exe' : 'feather');
const CONTENT = { width: 1280, height: 720 };
const TOOLBAR_HEIGHT = 80;
// window.json holds the outer frame. Title bar and borders take about 16 by
// 39 pixels at 100% scale; a little more is asked for so the page area is
// never smaller than CONTENT.
const FRAME = { width: 24, height: 56 };

const isToolbar = (page: Page) =>
  page.evaluate(() => typeof (window as any).feather === 'object').catch(() => false);

async function waitForPort(port: number): Promise<string> {
  for (let attempt = 0; attempt < 100; attempt++) {
    try {
      const response = await fetch(`http://127.0.0.1:${port}/json/version`);
      if (response.ok) {
        const version = await response.json();
        return typeof version?.webSocketDebuggerUrl === 'string'
          ? version.webSocketDebuggerUrl
          : `http://127.0.0.1:${port}`;
      }
    } catch {
    }
    await new Promise(resolve => setTimeout(resolve, 200));
  }
  throw new Error(`Feather did not open its DevTools port ${port}`);
}

export const featherTest = baseTest
    .extend<TraceViewerFixtures>(traceViewerFixtures)
    .extend<PageTestFixtures, FeatherWorkerFixtures>({
      browserVersion: [async ({ feather }, use) => use(feather.browser.version()), { scope: 'worker' }],
      browserMajorVersion: [async ({ feather }, use) => use(Number(feather.browser.version().split('.')[0])), { scope: 'worker' }],
      electronMajorVersion: [0, { scope: 'worker' }],
      isBidi: [false, { scope: 'worker' }],
      isAndroid: [false, { scope: 'worker' }],
      isElectron: [false, { scope: 'worker' }],
      isHeadlessShell: [false, { scope: 'worker' }],
      isFrozenWebkit: [false, { scope: 'worker' }],

      featherConfig: [{}, { option: true, scope: 'worker' }],

      feather: [async ({ playwright, featherConfig }, use, workerInfo) => {
        const port = 9820 + workerInfo.parallelIndex;
        const dataDir = await fs.promises.mkdtemp(path.join(os.tmpdir(), 'feather-pwtest-'));
        await fs.promises.writeFile(path.join(dataDir, 'config.json'), JSON.stringify({
          restore_session: false,
          block_trackers: false,
          // Nothing may freeze or unload a tab in the middle of a test.
          suspend_after_secs: 99999,
          discard_after_secs: 0,
          memory_budget_mb: 0,
          remote_debugging_port: port,
          ...featherConfig,
        }));
        // FEATHER_TEST_WINDOW="x,y" puts the window somewhere out of the way.
        const [x, y] = (process.env.FEATHER_TEST_WINDOW ?? '').split(',').map(Number);
        if (Number.isFinite(x) && Number.isFinite(y)) {
          await fs.promises.writeFile(path.join(dataDir, 'window.json'), JSON.stringify({
            x, y,
            width: CONTENT.width + FRAME.width,
            height: CONTENT.height + TOOLBAR_HEIGHT + FRAME.height,
          }));
        }

        // Linux and macOS take these settings as flags instead of config.json.
        // FEATHER_NO_SANDBOX=1 is for containers without user namespaces.
        const spawnArgs = WINDOWS
          ? ['about:blank']
          : [
              '--headless',
              '--remote-debugging-port', String(port),
              '--data-dir', dataDir,
              '--no-blocker',
              '--memory-budget-mb', '0',
              '--discard-after-secs', '0',
              ...(process.env.FEATHER_NO_SANDBOX === '1' ? ['--no-sandbox'] : []),
              'about:blank',
            ];
        const app = childProcess.spawn(FEATHER_EXE, spawnArgs, {
          env: { ...process.env, FEATHER_DATA_DIR: dataDir },
          stdio: 'ignore',
          // Its own process group, so the whole tree can be stopped below.
          detached: !WINDOWS,
        });
        try {
          const wsEndpoint = await waitForPort(port);
          const browser = await playwright.chromium.connectOverCDP(wsEndpoint);
          const context = browser.contexts()[0];
          for (let attempt = 0; attempt < 50 && context.pages().length === 0; attempt++)
            await new Promise(resolve => setTimeout(resolve, 100));
          if (context.pages().length === 0)
            throw new Error('Feather did not expose an initial content page over CDP');

          // Security invariant: Feather's toolbar UI must NEVER be exposed over CDP.
          for (const page of context.pages()) {
            if (await isToolbar(page))
              throw new Error('Security violation: Feather\'s toolbar page was exposed over CDP');
          }

          const browserSession = await browser.newBrowserCDPSession();
          const tabs = () => context.pages();
          const newTab = async () => {
            // All tests share one browser context, so a test that changed its
            // default timeouts must not affect the next one.
            context.setDefaultTimeout(undefined as any);
            context.setDefaultNavigationTimeout(undefined as any);
            const opened = context.waitForEvent('page', { timeout: 15000 });
            try {
              await browserSession.send('Target.createTarget', { url: 'about:blank' });
            } catch {
              const res = await fetch(`http://127.0.0.1:${port}/json/new?about:blank`, { method: 'PUT' });
              if (!res.ok)
                throw new Error(`Failed to open new tab over CDP (HTTP ${res.status})`);
            }
            const page = await opened;
            if (await isToolbar(page))
              throw new Error('Security violation: newTab() attached to Feather\'s toolbar page');
            return page;
          };
          await use({ browser, context, dataDir, newTab, tabs });
          await browserSession.detach().catch(() => {});
          await browser.close().catch(() => {});
        } finally {
          if (app.pid && WINDOWS) {
            childProcess.spawnSync('taskkill', ['/pid', String(app.pid), '/T', '/F']);
          } else if (app.pid) {
            try {
              process.kill(-app.pid, 'SIGKILL');
            } catch {
            }
          }
          await fs.promises.rm(dataDir, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 }).catch(() => {});
        }
      }, { scope: 'worker' }],

      page: async ({ feather }, use) => {
        // The tab Feather started with stays open: closing the last tab
        // closes the browser.
        const keep = feather.tabs()[0];
        const page = await feather.newTab();
        await page.setViewportSize(CONTENT);
        // Diagnostic only, off by default: FEATHER_TEST_SETTLE_MS waits before
        // the test starts, to tell timing problems right after a tab opens
        // from problems that are always there. Do not use it for scores.
        const settle = Number(process.env.FEATHER_TEST_SETTLE_MS ?? 0);
        if (settle > 0)
          await new Promise(resolve => setTimeout(resolve, settle));
        await use(page);
        for (const tab of feather.tabs()) {
          if (tab === keep)
            continue;
          // Every tab shares one profile, so what a test stored would still
          // be there for the next one. Playwright's own runs get a fresh
          // context per test instead.
          await Promise.race([
            tab.evaluate(() => {
              try {
                localStorage.clear();
                sessionStorage.clear();
              } catch {
              }
            }),
            new Promise(resolve => setTimeout(resolve, 2000)),
          ]).catch(() => {});
          await tab.close().catch(() => {});
        }
        await feather.context.unrouteAll({ behavior: 'ignoreErrors' }).catch(() => {});
        await feather.context.clearCookies().catch(() => {});
      },
    });
