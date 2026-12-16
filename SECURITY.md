# Security Policy

Feather Browser takes browser and agent-automation security seriously. Our security model draws directly from Chromium's multi-process defense-in-depth architecture and the **Rule of 2**.

## Supported Versions

Security fixes are applied to the `main` branch and shipped in the latest release line:

| Version | Supported |
| --- | --- |
| Latest release (`1.2.x` / `main`) | Yes |
| Older releases (`< 1.2.0`) | No (please upgrade to the latest release) |

## Security Architecture Overview

- **Sandboxed Content Workers (`--engine feather`)**: Web content parsing, CSS/layout, rendering, and JavaScript execution run inside an isolated OS-sandboxed `feather-viewer --content-worker` process (**Windows:** AppContainer, Low Integrity Level, Arbitrary Code Guard, strict handle allow-list, Win32k lockdown where applicable, and Job Object process/memory limits; **Linux target:** `seccomp-bpf`, user/net/mount namespaces, Landlock LSM, `PR_SET_NO_NEW_PRIVS`, and `PR_SET_PDEATHSIG` — see [`docs/LINUX_PORT.md`](docs/LINUX_PORT.md)).
- **JIT-Free Execution Model**: Feather's pure-Rust JavaScript engine (`feather-js`) runs a bytecode interpreter with no JIT compiler, avoiding RWX executable pages and reducing kernel/memory exploit surface.
- **Trusted Broker IPC**: The content worker holds no direct network or filesystem capabilities. All HTTP fetches, cookie access, and frame-buffer transfers cross an explicit broker IPC channel that enforces scheme, size, and isolation policies.
- **Loopback-Only Automation Surfaces**: Chrome DevTools Protocol (`--remote-debugging-port`) and the HTTP fleet control API (`--control-port`) bind only to `127.0.0.1`.
- **Isolated MCP Profiles**: The official MCP server (`mcp/`) launches a private headless Feather process with a dedicated temporary profile directory per session and never attaches to a user's interactive browser window.

## Reporting a Vulnerability

**Please do not report security vulnerabilities through public GitHub issues, discussions, or pull requests.**

Instead, report vulnerabilities privately using **GitHub Security Advisories**:

- Submit a private report at: <https://github.com/ShikeChen01/feather-browser/security/advisories/new>

### What to Include

To help us reproduce, triage, and fix the issue quickly, please include:

- **Affected component**: Browser shell (`src/`), pure-Rust engine (`engine/`), sandbox/broker (`engine/crates/sandbox` or `viewer`), CDP bridge, official MCP server (`mcp/`), or installer (`installer/`).
- **Platform & version**: OS version, architecture, Feather version (`feather --version`), and engine mode (`--engine feather` vs Chromium/WebView2).
- **Impact & threat model**: What boundary is crossed (e.g., sandbox escape, broker validation bypass, memory corruption, arbitrary file read/write, cross-origin data leak, CDP/IPC privilege escalation).
- **Minimal reproduction**: Exact CLI flags, HTML/JS/CSS proof of concept, or steps to trigger the bug.

### Response Timeline

- **Acknowledgment**: Within 3 business days.
- **Triage & severity assessment**: Within 7 business days.
- **Coordinated disclosure**: We will coordinate fix development, regression testing, and public disclosure with you once a patched release is available. We ask for reasonable coordinated disclosure (typically up to 90 days, matching Chromium/Google Project Zero guidelines) before public release of exploit details.

## Out of Scope

- Denial-of-service crashes caused solely by maliciously large pages that stay contained within a sandboxed worker process without privilege escalation or memory corruption (still welcome as normal bug reports).
- Attacks requiring an attacker who already has arbitrary local code execution under the same user account and full access to loopback ports.
- Vulnerabilities in third-party Chromium / WebView2 runtimes installed on the host OS (please report those upstream to Chromium / Microsoft Edge).
