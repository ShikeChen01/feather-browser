# Contributing to Feather Browser

Thank you for your interest in contributing to **Feather Browser**! Feather follows engineering, commit, code-review, and security practices modeled directly on the **Chromium** project, adapted for our Rust, C++20, and TypeScript codebase.

All contributors and maintainers are expected to uphold our [Code of Conduct](CODE_OF_CONDUCT.md). By submitting a pull request, you agree that your contributions are licensed under the project's [MIT License](LICENSE).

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
| `src/` | Browser shell, CLI, loopback control API, CDP bridge, tab actor, and OS hosts (Windows/Linux/macOS) |
| `native/` | Windows C++20 native helpers (process-tree memory accounting, Win32 helpers) |
| `engine/crates/*` | Pure-Rust browser engine workspace (`dom`, `html`, `css`, `style`, `layout`, `js`, `runtime`, `gfx`, `canvas`, `svg`, `fetch`, `net`, `cdp`, `sandbox`, `security`, `viewer`, etc.) |
| `mcp/` | Official Model Context Protocol server (`feather-mcp-server`) for AI agents |
| `installer/` | Windows native installer (`FeatherSetup.exe`) and uninstaller |
| `ui/` | Isolated browser chrome UI assets |
| `tools/` | Release packaging (`pack-release.ps1`) and benchmark scripts |
| `docs/` | User guide, developer guide, architecture overview, and benchmark data |

---

## Prerequisites & Local Verification

- **Rust**: 1.88+ (Edition 2024) with `rustfmt` and `clippy` components (`rustup component add rustfmt clippy`).
- **Windows x64** (for the full browser shell, installer, and pure-Rust `--engine feather` worker): Visual Studio 2022 C++20 Build Tools.
- **Node.js 22+** (for the official MCP server in `mcp/`).

### Browser Shell (Linux / macOS)

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

### Browser Shell, Pure-Rust Engine & Installer (Windows PowerShell)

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

```powershell
Push-Location mcp
npm ci
npm run build
npm run smoke   # runs all 29 end-to-end tool checks against headless Feather
Pop-Location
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

Use Conventional Commits with a Chromium-style structured body:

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
- **Common scopes**: `runtime`, `layout`, `style`, `dom`, `js`, `gfx`, `fetch`, `viewer`, `cdp`, `sandbox`, `shell`, `mcp`, `installer`, `docs`, `ci` (use `engine` when a fix spans multiple crates in `engine/` and `src/`).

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
- **Minimize `unsafe`.** Prefer safe Rust abstractions. Every `unsafe` block or `unsafe fn` **must** carry an adjacent `// SAFETY:` comment explaining the exact invariants that make it sound.
- **No silent panics on untrusted web/IPC input.** Never `.unwrap()` or `.expect()` on network bytes, HTML/CSS/JS inputs, CDP JSON parameters, or worker IPC messages in production paths — return typed errors instead.
- Prefer explicit, small functions and cohesive data types over sprawling monoliths.

### C++20 (`native/`)

- Use RAII wrappers for Win32 handles, COM interfaces, and memory allocations.
- Compile cleanly without warnings under MSVC `/W4`.
- Validate all buffer lengths and integer conversions across FFI boundaries.

### TypeScript (`mcp/`)

- Target Node.js 22+ ESM with strict TypeScript (`npm run build` must succeed with zero errors).
- Keep tool schemas (`zod`) and descriptions clear, concise, and actionable for AI agents.
- Every user-facing error should explain what failed and how to recover.
- Keep `mcp/page/agent.js` compatible with plain ES5 so it runs reliably across Feather's JS runtime without a bundler step.

---

## Security & Sandbox Invariants (Rule of 2)

Feather adopts Chromium's **[Rule of 2](https://chromium.googlesource.com/chromium/src/+/main/docs/security/rule-of-2.md)**: no component may simultaneously handle **(1) untrustworthy inputs**, **(2) unsafe code or privileged OS APIs**, and **(3) no sandbox**.

When modifying the engine, broker, or CDP layer, preserve these invariants:

1. **Content worker isolation (`feather-viewer --content-worker`)**:
   - Runs inside an OS sandbox (Windows AppContainer + Low Integrity Level + Arbitrary Code Guard + Job Object with child-process restriction).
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
- **Guard memory and latency.** Feather's defining value is low RAM footprint and fast startup. Avoid adding heavy dependencies, per-tab background threads that spin when idle, or unnecessary heap copies of RGBA framebuffers. If your change affects memory or CPU usage, include before/after measurements in the PR description.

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
- Follow Chromium's guiding principle: approve a CL once it clearly improves the overall health of the codebase, even if it isn't "perfect".

---

## Design Docs for Larger Changes

Before implementing a major architectural change (for example, a new engine crate, IPC/sandbox boundary change, new MCP tool group, or new platform backend), open a GitHub issue proposing the design first. A short, 1-page note covering:

- **Problem & Goals** (and explicit **Non-goals**)
- **Proposed Architecture / API**
- **Security, Sandbox & Memory Impact**
- **Testing & Rollout Plan**

saves review time and ensures alignment before large patches are written.
