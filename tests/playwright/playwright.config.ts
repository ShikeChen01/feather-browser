// Playwright configuration for running its page tests against Feather.
// Copied into <playwright>/tests/feather by run.mjs.

import type { Config, PlaywrightTestOptions, PlaywrightWorkerOptions } from '@playwright/test';
import * as path from 'path';

process.env.PWTEST_UNDER_TEST = '1';
process.env.PWPAGE_IMPL = 'feather';

const testDir = path.join(__dirname, '..');
const metadata = {
  platform: process.platform,
  headless: 'headed',
  browserName: 'feather',
  channel: undefined,
  mode: 'default',
  video: false,
};

const config: Config<PlaywrightWorkerOptions & PlaywrightTestOptions> = {
  testDir,
  outputDir: process.env.FEATHER_PW_OUTPUT ?? path.join(__dirname, '..', '..', 'test-results-feather'),
  expect: { timeout: 10000 },
  timeout: 30000,
  globalTimeout: 3 * 60 * 60 * 1000,
  // One Feather window at a time.
  workers: 1,
  retries: 0,
  reporter: [
    ['line'],
    ['json', { outputFile: process.env.FEATHER_PW_REPORT ?? path.join(__dirname, 'feather-report.json') }],
  ],
  projects: [
    {
      name: 'feather-page',
      // Share reference screenshots with Chromium.
      snapshotPathTemplate: '{testDir}/{testFileDir}/{testFileName}-snapshots/{arg}-chromium{ext}',
      use: { browserName: 'chromium', headless: false },
      testDir: path.join(testDir, 'page'),
      metadata,
    },
    {
      name: 'feather',
      use: { browserName: 'chromium', headless: false },
      testDir: path.join(testDir, 'feather'),
      metadata,
    },
  ],
};

export default config;
