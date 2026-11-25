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
  /** Feather's own toolbar page. Tests must leave it alone. */
  toolbar: Page;
  dataDir: string;
  /** Opens a tab the way the "+" button does and returns its page. */
  newTab: () => Promise<Page>;
  /** Pages of tabs, without the toolbar. */
  tabs: () => Page[];
};

type FeatherWorkerFixtures = PageWorkerFixtures & {
  /** Extra keys for Feather's config.json. */
  featherConfig: Record<string, unknown>;
  feather: FeatherApp;
};

const FEATHER_EXE = process.env.FEATHER_EXE ?? path.join(__dirname, '..', '..', '..', '..', 'target', 'release', 'feather.exe');
const CONTENT = { width: 1280, height: 720 };
const TOOLBAR_HEIGHT = 80;
// window.json holds the outer frame. Title bar and borders take about 16 by
// 39 pixels at 100% scale; a little more is asked for so the page area is
// never smaller than CONTENT.
const FRAME = { width: 24, height: 56 };

const isToolbar = (page: Page) =>
  page.evaluate(() => typeof (window as any).feather === 'object').catch(() => false);

async function waitForPort(port: number) {
  for (let attempt = 0; attempt < 100; attempt++) {
    try {
      const response = await fetch(`http://127.0.0.1:${port}/json/version`);
      if (response.ok)
        return;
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

        const app = childProcess.spawn(FEATHER_EXE, ['about:blank'], {
          env: { ...process.env, FEATHER_DATA_DIR: dataDir },
          stdio: 'ignore',
        });
        try {
          await waitForPort(port);
          const browser = await playwright.chromium.connectOverCDP(`http://127.0.0.1:${port}`);
          const context = browser.contexts()[0];
          let toolbar: Page | undefined;
          for (let attempt = 0; attempt < 50 && !toolbar; attempt++) {
            for (const page of context.pages()) {
              if (await isToolbar(page))
                toolbar = page;
            }
            if (!toolbar)
              await new Promise(resolve => setTimeout(resolve, 100));
          }
          if (!toolbar)
            throw new Error('Feather\'s toolbar page was not found');
          const tabs = () => context.pages().filter(page => page !== toolbar);
          const newTab = async () => {
            // All tests share one browser context, so a test that changed its
            // default timeouts must not affect the next one.
            context.setDefaultTimeout(undefined as any);
            context.setDefaultNavigationTimeout(undefined as any);
            const opened = context.waitForEvent('page', { timeout: 15000 });
            await toolbar.evaluate(() => {
              const post = (message: object) => (window as any).ipc.postMessage(JSON.stringify(message));
              post({ cmd: 'new_tab' });
              post({ cmd: 'navigate', text: 'about:blank' });
            });
            return await opened;
          };
          await use({ browser, context, toolbar, dataDir, newTab, tabs });
          await browser.close().catch(() => {});
        } finally {
          childProcess.spawnSync('taskkill', ['/pid', String(app.pid), '/T', '/F']);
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
