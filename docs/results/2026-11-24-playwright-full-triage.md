# Playwright page suite on Feather: full run, 2026-11-24

Playwright's own page tests (`tests/page`, commit 0caa804, 136 spec files), run by `tests/playwright/run.mjs` against the Feather release build of that afternoon (before the window-placement and extension-sync fixes; those do not touch page behaviour), one worker, window on a virtual display. Baseline: the same files on Playwright's Chrome for Testing 159, headless.

| | Passed | Failed | Skipped |
| --- | --- | --- | --- |
| Feather | 2,544 | 46 | 56 |
| Chrome for Testing 159 (headless) | 2,620 | 0 | 21 |

Feather passes 98.2% of the tests that ran. It took 34 minutes; four Rust builds were running on the machine at the same time. Raw tables: `2026-11-24-playwright-full-feather.txt` and `.json`, `2026-11-24-playwright-full-chromium-159.json`.

Feather skips 35 more tests than the baseline. Thirty are Playwright's own rules for a visible browser (drag, mouse and focus tests it only runs headless); five are a Firefox-only file the baseline project does not include.

## The 46 failures

| Count | Cause | Kind |
| --- | --- | --- |
| 35 | A page opened with `window.open` or `target=_blank` becomes a Feather tab, and WebView2 does not report that tab to DevTools clients as a popup of its opener. Every test that waits for a `popup` event times out. | Engine (WebView2), known |
| 3 | The first key events sent right after a navigation are sometimes lost (KB-014, KB-018, KB-052 in this run). | **Feather defect, cause unknown** |
| 3 | Uploads over 50 MB (IF-009, IF-011, FC-001): Playwright refuses them for a browser it attached to over DevTools. | Harness |
| 1 | ST-027: local storage left by an earlier test. All tabs share one profile. | Harness, fixed |
| 1 | NE-096 (service worker with routing): timed out once. | Not reproduced |
| 1 | FC-027: the last step opens a file picker with nobody listening for it; in a visible browser that is a real dialog, and closing the tab then hangs. | Visible-browser behaviour; see below |
| 1 | CL-002: a mouse press never arrives on a `<frameset>` page. | Feather or engine, cause unknown |
| 1 | PA-018 expects `navigator.webdriver` to be true. | Expected: Feather is not started in automation mode |

Popup tests: PO-001 to PO-013, PO-030, WA-082 to WA-088, WA-090, EH-061, EH-069, AW-019, PA-003, PA-011, CL-003, CM-010, NA-069, NA-086, NE-027, NE-079, IF-008, MO-018.

## Checks after the run

On the rebuilt Feather (with the fixes), each test three times:

- **Local storage:** the harness now clears storage when it closes a tab. 27 of 27 pass.
- **NE-096:** 3 of 3 pass.
- **FC-027, CL-002, PA-018:** fail 3 of 3. That FC-027 opens a real dialog is my reading of the test, not something I watched on screen.
- **Keyboard:** `page-keyboard.spec.ts` three times over, on three occasions: 18, 13 and 10 failures out of 144, in different tests each time, always the first key or keys after `page.goto`. Waiting 500 ms after the tab opens before the test starts (13 failures against 10 without) changes nothing, so this is not focus still moving from the address bar when a tab is new. It does not happen in headless Chromium. Whether it happens in Edge with a visible window was not tested. Open as task `first-keys-lost`.

## What to make of it

For an agent driving Feather over DevTools, two things here matter: popups are invisible to the client (35 tests, one cause), and about one keyboard test run in ten loses its first key. Neither shows up when a person uses the browser.
