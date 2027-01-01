# Feather Browser

Feather is a small Rust program that runs the Chromium you already have with lower memory use, for browser automation and AI agents. On Linux and macOS it starts your installed Chrome or Chromium. On Windows it uses the system's WebView2.

It is **not a new browser engine**. Pages are rendered by Chromium, and Playwright, Puppeteer and other DevTools clients connect as usual. Feather adds:

- Chromium flags chosen for memory, and a limit on renderer processes
- a built-in ad and tracker blocker (4,570 domains)
- idle-tab handling: Windows freezes, then unloads them; Linux and macOS close them
- a small local HTTP API to open tabs and read memory use
- an [MCP server](docs/MCP.md) that returns pages as short text outlines

![The MCP server on Hacker News, Wikipedia and GitHub](docs/benchmarks/agent-session-preview.gif)

*The MCP server driving Feather on Linux. A fixed script picks the calls, not a language model. ([video](docs/benchmarks/agent-session.mp4))*

## How much memory it saves

### Linux: 10 live sites

All tabs open, headless, median of 5 runs:

| | Private memory | vs. Chrome |
| --- | ---: | ---: |
| Chrome | 897 MiB | |
| Chrome with Feather's flags | 826 MiB | −8% |
| **Feather** | **774 MiB** | **−14%** |

About half of the saving comes from flags you could pass to Chrome yourself. The rest comes from blocking ads and trackers.

### Windows: 10 live sites

One tab in use, visible window, median of 3 runs:

| | In RAM | Reserved |
| --- | ---: | ---: |
| Chrome | 1,497 MiB | 2,181 MiB |
| Feather, every tab kept running | 723 MiB (−52%) | 1,306 MiB (−40%) |
| Feather, default: idle tabs freeze | 302 MiB (−80%) | 1,210 MiB (−45%) |

**The −80% row does not apply to agents.** Freezing pauses while Playwright, Puppeteer or another DevTools client is connected, so expect the "every tab kept running" row then.

All of this is from one machine, with Linux under WSL2. [Benchmarks](docs/BENCHMARKS.md) has the method, raw data and scripts, including cases where Feather does worse.

## Quickstart (Linux)

You need Chrome or Chromium installed.

```bash
curl -fsSL https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz | tar -xz
./feather-linux-x64/feather --headless --remote-debugging-port 9222
```

Add `--no-sandbox` in a container that does not allow Chromium's sandbox. Then connect:

```javascript
import { chromium } from 'playwright';
const browser = await chromium.connectOverCDP('http://127.0.0.1:9222');
const page = await browser.newPage();
await page.goto('https://example.com');
```

**Other downloads:** [macOS Apple Silicon](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-arm64.tar.gz) · [macOS Intel](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-x64.tar.gz) · [Windows installer](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe) · [Windows zip](https://github.com/ShikeChen01/feather-browser/releases/latest/download/Feather-win64.zip) · [checksums](https://github.com/ShikeChen01/feather-browser/releases/latest/download/SHA256SUMS.txt)

## MCP server

Needs Node.js 22 or later. On Linux and macOS, first put the program you unpacked where the server looks for it (on macOS the folder is `feather-macos-arm64` or `feather-macos-x64`):

```bash
mkdir -p ~/.local/bin && cp feather-linux-x64/feather ~/.local/bin/
```

Or set `FEATHER_BIN` to its full path. On Windows, the installer is enough. Then:

```bash
git clone https://github.com/ShikeChen01/feather-browser
cd feather-browser/mcp && npm install && npm run build
claude mcp add --scope user feather -- node "$PWD/dist/index.js"
```

It has 46 tools of its own. `--compat playwright` and `--compat devtools` offer the tool names of `@playwright/mcp` and `chrome-devtools-mcp` instead. See the [MCP guide](docs/MCP.md) for other clients.

## Limits

- **Automatic tab closing does nothing while an agent is connected.** On Linux and macOS, going over `--memory-budget-mb` then only prints a warning.
- **On Linux and macOS, closed tabs are gone.** With no client connected, idle tabs close after 10 minutes, or sooner over 1,200 MB. Set `--discard-after-secs 0 --memory-budget-mb 0` to turn this off.
- **Windows does not report popups to DevTools clients**, so Playwright's `popup` event never fires there. Of Playwright's own page tests, 2,640 of 2,654 pass on Linux and 2,547 of 2,590 on Windows ([details](docs/BENCHMARKS.md)).
- **DevTools and the control API have no password.** They listen on `127.0.0.1` only, but any program on your machine can use them. See [SECURITY.md](SECURITY.md).

## More

[User guide](docs/USER_GUIDE.md) · [Architecture](docs/ARCHITECTURE.md) · [Building from source](docs/DEVELOPER.md) · [Contributing](CONTRIBUTING.md)

MIT licensed. See [LICENSE](LICENSE) and [third-party notices](THIRD_PARTY_NOTICES.md).
