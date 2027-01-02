# Contributing to Feather Browser `v1.5.3`

Thank you for your interest in contributing to **Feather Browser `v1.5.3`** — a lightweight, low-RAM browser runtime and official MCP server built specifically for AI agents and modern web workloads!

Our engineering, review, and security practices are inspired by the **Chromium** project (small CLs, atomic commits, strict isolation), adapted for a compact Rust, C++20, and TypeScript codebase.

All contributors and maintainers are expected to uphold our [Code of Conduct](CODE_OF_CONDUCT.md). By submitting a pull request, you agree that your contributions are licensed under the project's [MIT License](LICENSE).

---

## Start Here: Make Your First PR in 15 Minutes

Build and test unified **Feather Browser `v1.5.3`** and the official MCP server directly on **Windows, Linux, or macOS**:

1. **Cross-platform browser host (`src/unix_host.rs`, `src/win_main.rs`, `src/blocklist.rs`, `src/control.rs`):**
   Improve CLI ergonomics, memory governance, 4,570-domain blocking, Docker workflows, CDP discovery, or the loopback fleet control API.
2. **Official MCP server (`mcp/`):**
   Cross-platform Node.js 22+ TypeScript MCP server (`46` native `feather_*` tools, plus `57` `@playwright/mcp` and `32` `chrome-devtools-mcp` compat tools; verified by `npm run smoke`, `npm run smoke:compat` and `npm run smoke:devtools`).
3. **Windows native helpers & installer (`native/`, `installer/`):**
   Optimize the `1.1 MiB` Win32 native toolbar, flat-arena C++20 ad/tracker blocker, process-tree memory accounting, or `FeatherSetup.exe`.

---

## Table of Contents

1. [Repository Layout](#repository-layout)
2. [Prerequisites & Local Verification](#prerequisites--local-verification)
3. [Small CLs & Atomic Commit Standard](#small-cls--atomic-commit-standard)
4. [Code Style & Language Standards](#code-style--language-standards)
5. [Security & Isolation Invariants](#security--isolation-invariants)
6. [Testing & Performance Requirements](#testing--performance-requirements)
7. [Code Review Guidelines](#code-review-guidelines)
8. [Design Docs for Larger Changes](#design-docs-for-larger-changes)

---

## Repository Layout

| Directory | Role |
| --- | --- |
| `src/` | Unified Rust browser host, CLI, 4,570-domain blocklist, loopback fleet control API, and OS hosts (`unix_host.rs` for Linux/macOS, `win_main.rs` + `view.rs` + `native_ui.rs` for Windows) |
| `native/` | Windows C++20 native helpers (Win32 toolbar host, flat-arena 4,570-domain blocker, process-tree memory accounting) |
| `mcp/` | Official `v1.5.3` cross-platform Model Context Protocol server (`feather-mcp-server`) — 46 native tools, plus 57 Playwright and 32 DevTools compat tools |
| `installer/` | Windows native installer (`FeatherSetup.exe`) and uninstaller |
| `ui/` | Isolated browser chrome UI assets |
| `assets/` | Built-in 4,570-domain blocklist (`blocklist.txt`) and icons |
| `tools/` | Release packaging (`pack-release.ps1`), benchmark harnesses, chart generators, and demo builders |
| `docs/` | Architecture ([`ARCHITECTURE.md`](docs/ARCHITECTURE.md)), MCP guide ([`MCP.md`](docs/MCP.md)), user/developer guides, and benchmark data |

---

## Prerequisites & Local Verification

- **Rust**: 1.88+ (Edition 2024) with `rustfmt` and `clippy` components (`rustup component add rustfmt clippy`).
- **Windows x64**: Visual Studio 2022 C++20 Build Tools.
- **Linux & macOS**: Standard Rust toolchain (plus system Chromium/Chrome/Brave/Edge for runtime & MCP smoke tests).
- **Node.js 22+**: For the official MCP server in `mcp/`.

### Linux & macOS

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test -- --nocapture
cargo build --release
```

### Windows PowerShell (Browser Host & Installer)

```powershell
# 1. Browser host (use --test-threads=1 on Windows because process-tree
#    memory tests inspect child processes of the test runner)
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test -- --test-threads=1
cargo build --release

# 2. Native Windows installer (when touching installer/)
cargo clippy --manifest-path installer\Cargo.toml --target-dir target\installer --all-targets -- -D warnings
cargo test --manifest-path installer\Cargo.toml --target-dir target\installer
```

### Official MCP Server (`mcp/` — `v1.5.3`)

```bash
cd mcp
npm ci
npm run build
npm run smoke           # 49 checks across all 46 native feather_* tools
npm run smoke:compat    # 17 checks for --compat playwright (57 tools) and --compat both (103 tools)
npm run smoke:devtools  # 9 checks for --compat devtools (32 tools) and --compat all (135 tools)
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
- **Common scopes**: `shell`, `unix`, `win`, `native`, `blocker`, `control`, `mcp`, `installer`, `ui`, `tools`, `docs`, `ci`

Example:

```text
feat(mcp): add --compat playwright drop-in compatibility mode

Teams migrating from @playwright/mcp have existing prompts and tool
allow-lists referencing browser_* tool names.

- Add compat-playwright.ts exposing all 21 browser_* tools backed by
  Feather Browser v1.5.3.
- Support --compat <feather|playwright|both> and FEATHER_MCP_COMPAT.
- Add 13 end-to-end checks in mcp/scripts/smoke-compat.ts.

Test: cd mcp && npm run build && npm run smoke && npm run smoke:compat
```

---

## Code Style & Language Standards

### Rust (`src/`, `installer/`)

- Format all code with `cargo fmt` (`rustfmt` defaults, LF line endings, UTF-8 without BOM).
- Zero warnings under `cargo clippy --all-targets -- -D warnings`.
- **Keep `src/unix_host.rs` `#![forbid(unsafe_code)]`.** Any Windows Win32/COM `unsafe` block or `unsafe fn` **must** carry an adjacent `// SAFETY:` comment explaining the exact invariants that make it sound.
- **No panics on untrusted web, CLI, or IPC input.** Never `.unwrap()` or `.expect()` on network bytes, HTTP control requests, or CDP JSON parameters in production paths — return typed errors instead.
- Prefer explicit, small functions and cohesive data types over sprawling monoliths.

### C++20 (`native/`)

- Use RAII wrappers for OS handles, COM interfaces, and memory allocations.
- Compile cleanly without warnings (`/W4` under MSVC).
- Validate all buffer lengths and integer conversions across FFI boundaries.

### TypeScript (`mcp/`)

- Target Node.js 22+ ESM with strict TypeScript (`npm run build` must succeed with zero errors).
- Keep tool schemas (`zod`) and descriptions clear, concise, and actionable for AI agents.
- Every user-facing error should explain what failed and how to recover.
- Keep `mcp/page/agent.js` plain ES5 with no bundler step so it injects cleanly into any page context.

---

## Security & Isolation Invariants

When modifying the browser host, blocker, control API, or MCP server, preserve these invariants:

1. **Loopback-only CDP & Control API:**
   - Bind `--remote-debugging-port` and `--control-port` exclusively to `127.0.0.1`.
   - Never expose debugging or control sockets to non-loopback network interfaces.
   - Keep web pages out of the control API: every route goes through `src/http_guard.rs`, and routes that change something require `POST`.
   - Never automatically close a tab that is in use (`src/tab_reaper.rs`).
2. **Strict profile & session isolation:**
   - Automation and MCP sessions always run in dedicated `--data-dir` profiles (ephemeral by default) and never attach to or inspect a user's interactive browser window.
   - Clean up temporary session profiles and orphaned headless instances strictly via their recorded loopback DevTools `wsUrl`.
3. **Blocker & native FFI safety:**
   - Keep the 4,570-domain blocker zero-interference with CDP and loopback traffic.
   - Maintain bounds-checked, RAII-managed native memory across all `native/` C++20 modules.
4. **Private security reporting:**
   - Do **not** open public issues or PRs for unpatched security vulnerabilities. Follow [SECURITY.md](SECURITY.md).

---

## Testing & Performance Requirements

- **Regression tests are required for bug fixes.** Every fix should add a test that fails before the fix and passes after:
  - Host, CLI, blocklist, and control API tests in `src/` and `tests/`.
  - Installer tests in `installer/`.
  - Native MCP tool tests in `mcp/scripts/smoke.ts` and compatibility tests in `mcp/scripts/smoke-compat.ts`.
- **Keep tests deterministic and self-contained.** Serve test fixtures from ephemeral local `127.0.0.1:0` servers rather than relying on live external websites.
- **Guard memory, binary size, and latency.** Feather's defining value is low RAM footprint, tiny Windows host size (`1.1 MiB`), and fast startup for AI agent fleets. Avoid adding heavy third-party dependencies or idle background polling loops. If your change affects memory, startup time, or binary size, include before/after measurements in the PR description.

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
- Approve a PR once it clearly improves the overall health of the codebase.

---

## Design Docs for Larger Changes

Before implementing a major architectural change (for example, a new memory-governance policy, fleet control API extension, or new MCP tool group), open a GitHub issue proposing the design first. A short, 1-page note covering:

- **Problem & Goals** (and explicit **Non-goals**)
- **Proposed Architecture / API**
- **Security, Isolation & Memory Impact**
- **Testing & Rollout Plan**

saves review time and ensures alignment before large patches are written.
