## Summary

<!-- Briefly describe what this PR does and why it is needed (1-3 sentences). -->

## Related Issues

<!-- Link related issues, e.g., Fixes #123 or Relates to #456. -->

## Changes

<!-- Bullet list of key changes grouped logically. Keep PRs small and focused per CONTRIBUTING.md. -->
-

## Security & Memory Impact

<!-- Note any changes to sandbox/IPC boundaries, unsafe code, CDP/control surfaces, or RAM/process footprint. Write "None" if not applicable. -->
-

## Verification

<!-- List the exact commands and tests you ran locally. -->
- [ ] `cargo fmt --check`
- [ ] `cargo clippy --all-targets -- -D warnings`
- [ ] Unit / integration tests pass (`cargo test` on Linux/macOS, `cargo test -- --test-threads=1` on Windows)
- [ ] Engine tests pass (if touching `engine/`: portable crates on Linux/macOS, or `cargo test -p feather-runtime` and `cargo test -p feather-viewer` on Windows)
- [ ] MCP server builds (and passes `npm run smoke` where headless `--engine feather` is available)

## Checklist

- [ ] Commits are small, atomic, bisect-clean, and follow the [Conventional Commits + Chromium CL format](CONTRIBUTING.md#small-cls--atomic-commit-standard).
- [ ] Bug fixes include a regression test.
- [ ] Any new `unsafe` block includes a `// SAFETY:` invariant comment.
- [ ] User-facing docs (`README.md`, `docs/`, `mcp/README.md`) are updated if behavior or CLI/MCP interfaces changed.
- [ ] No generated build artifacts (`target/`, `dist/`, `mcp/dist/`, `node_modules/`) or personal filesystem paths are committed.
