# Security Policy

## Supported Versions

| Version | Supported |
| --- | --- |
| Latest release (`1.5.x`) | Yes |
| Older releases | No (please upgrade) |

## Security Model

Feather is a host around a Chromium runtime you already have: system Chromium/Chrome on Linux and macOS, Microsoft Edge WebView2 on Windows. It does not include a browser engine or a sandbox of its own.

- **Web content is isolated by Chromium's sandbox, not by Feather.** Keep the underlying browser up to date. `--no-sandbox` turns that sandbox off; use it only inside a container or VM you are willing to lose, and not for pages you do not trust.
- **DevTools (`--remote-debugging-port`) gives full control of the browser.** It listens on `127.0.0.1` only, but has no password: any program running on the machine can read pages and cookies through it. In headless mode only the endpoint's own address is accepted as a WebSocket `Origin`, so web pages cannot connect. `--remote-allow-origins '*'` removes that protection. Opening the port also turns off Chromium's rule of ignoring clicks and keys until a new page is first drawn, because scripts lose their input to it. On Linux and macOS the port is always open.
- **The control API (`--control-port`) is off by default** and listens on `127.0.0.1` only. It also refuses requests whose `Host` is not loopback (DNS rebinding) and requests made by web pages (`Origin` or cross-site `Sec-Fetch-Site`), and every route that changes something requires `POST`. Like DevTools, it does not authenticate local programs.
- **The ad/tracker blocker is not a security boundary.** It reduces memory and noise; it does not protect against malicious sites.
- **MCP sessions are separate from your own browsing.** The MCP server (`mcp/`) starts a private headless Feather on a random port with a temporary profile, and deletes that profile when it stops. It never attaches to a Feather window you have open.
- **Memory safety:** the Linux and macOS host is `#![forbid(unsafe_code)]`. The Windows host uses `unsafe` Rust and C++20 helpers (`native/`) to call Win32 and WebView2.

## Reporting a Vulnerability

**Please do not report security vulnerabilities through public GitHub issues, discussions, or pull requests.** Report them privately through GitHub Security Advisories: <https://github.com/ShikeChen01/feather-browser/security/advisories/new>

Please include:

- **Affected component:** browser host (`src/`, `native/`), control API, MCP server (`mcp/`), or installer (`installer/`).
- **Platform and versions:** OS, architecture, `feather --version`, and the Chromium/Chrome/WebView2 version.
- **Impact:** what an attacker gains, and from what starting position (for example, a web page, or another local user).
- **Reproduction:** exact command-line flags and a minimal page or steps.

We aim to acknowledge reports within 3 business days and assess severity within 7. Please give us reasonable time to release a fix (typically up to 90 days) before publishing details.

## Out of Scope

- Attacks that need code already running as the same user on the same machine.
- Vulnerabilities in Chromium, Chrome or WebView2 themselves (please report those to Google or Microsoft).
