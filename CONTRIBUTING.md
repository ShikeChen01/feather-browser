# Contributing to Feather Browser

Thank you for your interest in contributing to **Feather Browser** — a lightweight, low-RAM browser runtime and clean-room Rust engine built specifically for AI agents!

Our engineering, review, and sandbox security practices are inspired by the **Chromium** project (small CLs, atomic commits, Rule of 2), adapted for a compact Rust, C++20, and TypeScript codebase.

All contributors and maintainers are expected to uphold our [Code of Conduct](CODE_OF_CONDUCT.md). By submitting a pull request, you agree that your contributions are licensed under the project's [MIT License](LICENSE).

---

## Start Here: Make Your First PR in 15 Minutes

Jump right in from **Linux, macOS, or Windows** — many of the highest-impact contributions need only Rust or Node.js:

1. **Core pure-Rust engine crates (`engine/`):**
   11 engine crates (`dom`, `html`, `xml`, `css`, `url`, `style`, `forms`, `webcore`, `regexp`, `bigint`, `date`) are `#![forbid(unsafe_code)]` with **zero OS dependencies** — run `cargo test` inside `engine/` immediately to work on web-standard edge cases, conformance tests, or memory optimizations.
2. **Official MCP server (`mcp/`):**
   Node.js 22+ TypeScript MCP server (`npm ci && npm run build`) — add agent tools, improve text-outline snapshots, or sharpen error recovery with zero Rust or C++ required.
3. **Linux & macOS Compatibility Host (`src/unix_host.rs`):**
   Pure `#![forbid(unsafe_code)]` Rust with zero native SDK dependencies (`cargo test` finishes in seconds) — improve CLI flags, Docker ergonomics, or fleet control endpoints.
4. **Linux & macOS native engine testing & feedback:**
   The native Unix/Linux port of the 8 OS-leaf crates in **[`docs/LINUX_PORT.md`](docs/LINUX_PORT.md)** is under active maintainer development (Linux/Docker and macOS); testing on Linux distros and macOS, bug reports, and design feedback are always welcome.

---

## Table of Contents

1. [Repository Layout](#repository-layout)
2. [Prerequisites & Local Verification](#prerequisites--local-verification)
3. [Small CLs & Atomic Commit Standard](#small-cls--atomic-commit-standard)
4. [Code Style & Language Standards](#code-style--language-standards)
5. [Security & Sandbox Invariants (Rule of 2)](#security--sandbox-invariants-rule-of-2)
6. [Testing & Performance Requirements](#testing--performance-requirements)
7. [Code Review Guidelines](#code-review-guidelines)
8. [Design Docs for Larger Changes](#design-docs-for-larger-changes)

---

## Repository Layout

| Directory | Role |
| --- | --- |
| `src/` | Browser shell, CLI, loopback control API, CDP bridge, tab actor, and OS hosts (`unix_host.rs` for Linux/macOS, `win_main.rs` for Windows) |
| `native/` | Windows C++20 native helpers (process-tree memory accounting, Win32 helpers) |
| `engine/crates/*` | 28-crate pure-Rust browser engine (`dom`, `html`, `css`, `style`, `layout`, `js`, `runtime`, `canvas`, `svg`, `fetch`, `cdp`, `security`, plus 8 thin OS-leaf crates — see [`docs/LINUX_PORT.md`](docs/LINUX_PORT.md)) |
| `mcp/` | Official Model Context Protocol server (`feather-mcp-server`) for AI agents |
| `installer/` | Windows native installer (`FeatherSetup.exe`) and uninstaller |
| `ui/` | Isolated browser chrome UI assets |
| `tools/` | Release packaging (`pack-release.ps1`) and benchmark scripts |
| `docs/` | Architecture, Linux engine port roadmap, user/developer guides, and benchmark data |

---

## Prerequisites & Local Verification

- **Rust**: 1.88+ (Edition 2024) with `rustfmt` and `clippy` components (`rustup component add rustfmt clippy`).
- **Linux / macOS**: No native SDKs needed for the Compatibility Host (`src/unix_host.rs`) or the 11 portable core crates in `engine/`.
- **Windows x64** (for the full dual-engine build, installer, and current `--engine feather` worker): Visual Studio 2022 C++20 Build Tools.
- **Node.js 22+** (for the official MCP server in `mcp/`).

### Linux & macOS

```bash
# 1. Compatibility Host (src/unix_host.rs)
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release

# 2. Portable pure-Rust engine crates (11 crates with zero OS dependencies)
cd engine
cargo fmt --check
cargo test \
  -p feather-bigint -p feather-css -p feather-date -p feather-dom \
  -p feather-forms -p feather-html -p feather-regexp -p feather-style \
  -p feather-url -p feather-webcore -p feather-xml
```

### Windows PowerShell (Full Engine, Shell & Installer)

```powershell
# 1. Pure-Rust engine workspace
Push-Location engine
cargo fmt --check
cargo clippy -p feather-runtime -p feather-viewer --all-targets -- -D warnings
cargo test -p feather-runtime
cargo test -p feather-viewer
cargo build --release -p feather-viewer --target-dir target\viewer
Pop-Location

# 2. Browser shell (use --test-threads=1 on Windows because process-tree
#    memory tests inspect child processes of the test runner)
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test -- --test-threads=1
cargo build --release

# 3. Native Windows installer (when touching installer/)
cargo clippy --manifest-path installer\Cargo.toml --target-dir target\installer --all-targets -- -D warnings
cargo test --manifest-path installer\Cargo.toml --target-dir target\installer
```

> **Note:** On Windows, `discover_worker_exe` prefers `engine/target/viewer/release/feather-viewer.exe` over debug builds. Whenever you modify `engine/`, rebuild the release `feather-viewer` binary before running root integration tests or `mcp` smoke tests.

### Official MCP Server (`mcp/`)

```bash
cd mcp
npm ci
npm run build
# Full end-to-end suite (39 checks across all 31 tools against headless --engine feather; Windows today, Linux & macOS in progress):
npm run smoke
```

---

## Small CLs & Atomic Commit Standard

Following Chromium's [Small CLs](https://google.github.io/eng-practices/review/developer/small-cls.html) guidelines, keep pull requests and commits small, focused, and bisect-clean.

### Principles

1. **One logical change per commit.** Do not bundle unrelated bug fixes, feature work, and formatting sweeps into a single monolithic commit.
2. **Separate refactoring from behavior changes.** Land mechanical renames, file moves, or preparatory refactors in their own commit before the commit that changes behavior.
3. **Every commit must build and pass tests.** Each commit in a PR branch must compile cleanly under `clippy -D warnings` and pass relevant tests so `git bisect` remains reliable across history.
4. **No generated build artifacts or personal paths.** Never commit `target/`, `dist/`, `mcp/dist/`, `node_modules/`, or user-specific filesystem paths.

### Commit Message Format

Use Conventional Commits with a structured body:

```text
<type>(<scope>): <imperative summary, <= 72 chars, no trailing period>

<Why this change is needed: describe the bug, constraint, or user-visible
problem before the change. Wrap body lines at 72 characters.>

- <Key change 1: what was changed and why>
- <Key change 2>

Test: <exact command(s) or test names run to verify this commit>
Fixes #123
```

- **Allowed types**: `feat`, `fix`, `perf`, `refactor`, `test`, `docs`, `build`, `ci`, `chore`, `revert`
- **Common scopes**: `runtime`, `layout`, `style`, `dom`, `js`, `gfx`, `fetch`, `net`, `viewer`, `cdp`, `sandbox`, `linux`, `shell`, `mcp`, `installer`, `docs`, `ci` (use `engine` when a fix spans multiple crates in `engine/` and `src/`).

Example:

```text
fix(runtime): compute rendered innerText excluding style and hidden nodes

Previously Element.prototype.innerText delegated to textContent, leaking
inline <style> and <script> contents as well as display:none subtrees
into page text reads.

- Add a rendered-text walker in elements.rs that skips <style>, <script>,
  <noscript>, <template>, and display:none / visibility:hidden subtrees.
- Preserve block boundaries, <br> line breaks, and <pre> whitespace.
- Add regression test inner_text_skips_style_script_and_hidden_elements.

Test: cargo test -p feather-runtime --test runtime inner_text
```

---

## Code Style & Language Standards

### Rust (`src/`, `engine/`, `installer/`)

- Format all code with `cargo fmt` (`rustfmt` defaults, LF line endings, UTF-8 without BOM).
- Zero warnings under `cargo clippy --all-targets -- -D warnings`.
- **Keep core crates `#![forbid(unsafe_code)]`.** Platform-specific FFI (`unsafe`) belongs strictly inside the 8 OS-leaf crates in `engine/crates/` or Windows helpers in `src/`. Every `unsafe` block or `unsafe fn` **must** carry an adjacent `// SAFETY:` comment explaining the exact invariants that make it sound.
- **No panics on untrusted web/IPC input.** Never `.unwrap()` or `.expect()` on network bytes, HTML/CSS/JS inputs, CDP JSON parameters, or worker IPC messages in production paths — return typed errors instead.
- Prefer explicit, small functions and cohesive data types over sprawling monoliths.

### C++20 (`native/` & OS-leaf bindings)

- Use RAII wrappers for OS handles, COM interfaces, and memory allocations.
- Compile cleanly without warnings (`/W4` under MSVC; `-Wall -Wextra` under GCC/Clang).
- Validate all buffer lengths and integer conversions across FFI boundaries.

### TypeScript (`mcp/`)

- Target Node.js 22+ ESM with strict TypeScript (`npm run build` must succeed with zero errors).
- Keep tool schemas (`zod`) and descriptions clear, concise, and actionable for AI agents.
- Every user-facing error should explain what failed and how to recover.
- Keep `mcp/page/agent.js` compatible with plain ES5 so it runs reliably across Feather's JS runtime without a bundler step.

---

## Security & Sandbox Invariants (Rule of 2)

Feather adopts Chromium's **[Rule of 2](https://chromium.googlesource.com/chromium/src/+/main/docs/security/rule-of-2.md)**: no component may simultaneously handle **(1) untrustworthy inputs**, **(2) unsafe code or privileged OS APIs**, and **(3) no sandbox**.

When modifying the engine, broker, Linux port backends, or CDP layer, preserve these invariants:

1. **Content worker isolation (`feather-viewer --content-worker`)**:
   - Runs inside an OS sandbox (**Windows:** AppContainer + Low Integrity Level + Arbitrary Code Guard + Job Object with child-process restriction; **Linux target:** `seccomp-bpf` + user/net/mount namespaces + Landlock LSM + `PR_SET_NO_NEW_PRIVS` + `PR_SET_PDEATHSIG`).
   - Must **never** open direct network sockets or access arbitrary host filesystem paths.
2. **Broker validation (`engine/crates/viewer/src/broker.rs`)**:
   - Treat every IPC message coming from a content worker as potentially compromised.
   - Enforce scheme, size, redirect, and cookie-isolation checks in the trusted broker process.
3. **CDP & Control API loopback isolation**:
   - Bind debugging and control endpoints exclusively to `127.0.0.1`.
   - Never weaken isolated agent profiles or attach MCP sessions to a user's interactive browser window.
4. **Private security reporting**:
   - Do **not** open public issues or PRs for unpatched security vulnerabilities. Follow [SECURITY.md](SECURITY.md).

---

## Testing & Performance Requirements

- **Regression tests are required for bug fixes.** Every fix should add a test that fails before the fix and passes after:
  - Engine runtime/layout/style/DOM unit tests in `engine/crates/*/tests/`.
  - End-to-end sandbox/CDP tests in `engine/crates/viewer/tests/` or `src/feather_cdp_bridge.rs`.
  - MCP tool tests in `mcp/scripts/smoke.ts`.
- **Keep tests deterministic and self-contained.** Serve test fixtures from ephemeral local `127.0.0.1:0` servers rather than relying on live external websites.
- **Guard memory and latency.** Feather's defining value is low RAM footprint and fast startup for AI agent fleets. Avoid adding heavy third-party dependencies, per-tab background threads that spin when idle, or unnecessary heap copies of RGBA framebuffers. If your change affects memory or CPU usage, include before/after measurements in the PR description.

---

## Code Review Guidelines

Feather follows [Google/Chromium Code Review Guidelines](https://google.github.io/eng-practices/review/):

### For Authors

- Perform a careful self-review of `git diff` before requesting review.
- Fill out the [Pull Request template](.github/PULL_REQUEST_TEMPLATE.md) clearly, including exact verification commands run.
- Keep commits clean and reviewable; respond to every review comment before re-requesting review.

### For Reviewers

- Focus on correctness, security boundaries, memory efficiency, maintainability, and test coverage — not personal style preferences when multiple valid approaches exist.
- Prefix optional polish suggestions with `Nit:` so authors know they are non-blocking.
- Be respectful, specific, and explain the *why* behind requested changes.
- Approve a PR once it clearly improves the overall health of the codebase, even if it isn't "perfect".

---

## Design Docs for Larger Changes

Before implementing a major architectural change (for example, a new Linux OS-leaf backend in `engine/`, IPC/sandbox boundary change, or new MCP tool group), open a GitHub issue proposing the design first. A short, 1-page note covering:

- **Problem & Goals** (and explicit **Non-goals**)
- **Proposed Architecture / API**
- **Security, Sandbox & Memory Impact**
- **Testing & Rollout Plan**

saves review time and ensures alignment before large patches are written.
