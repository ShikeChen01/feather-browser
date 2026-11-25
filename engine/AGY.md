# agy: you now lead the engine rewrite

The owner has asked that agy take over the from-scratch engine in this folder
(`engine/`). Claude (the coordinator) stays on as reviewer: it approves your
tool permissions for the owner, re-runs every number you report before it is
recorded or committed, keeps the plan (a DAG you cannot see; its state is
summarised below), and checks on you every 30 minutes.

Each job comes as a `TASK.md` brief. This file holds what is true for all of
them. Read `engine/README.md` too: it has the rules and the crate table.

## Rules for every job

- Own code from the specifications. No third-party crates for parsing,
  layout, scripting or anything the engine is about. `#![forbid(unsafe_code)]`
  except in the C++ binding crates that already allow it. Never panic, never
  overflow the native stack, never hang, on any input.
- Conformance suites under `engine/conformance/` are read-only.
- **The machine is short of memory.** Every cargo command from `engine/`,
  one at a time, always `-j 2` and a crate's own target folder:
  `cargo <cmd> -p <package> --target-dir target/<crate> -j 2`. Test runners at
  most 4 threads. (Lowered from -j 4 on 2026-11-25: the session was killed
  twice for low memory.) Never scan the whole tree (no recursive `du`, `find` or
  `Get-ChildItem -Recurse` over `engine/` or `target/`; use `git ls-files`).
  Stop every helper process you start.
- Every folder under `engine/crates/` is a workspace member: a new crate needs
  `src/lib.rs` before its `Cargo.toml`, and nothing may leave the workspace
  failing to build for others.
- No `git` command that changes anything (no commit, add, reset, checkout,
  stash, push). The coordinator commits what it has verified.
- Do not touch files outside the folders a brief names. Other workers may be
  editing other crates at the same time.
- Never read credential files, tokens or browser profiles; never sign in to
  anything; send nothing to outside services beyond downloading public
  specifications or test suites a brief asks for.

## Progress file

While a job runs, keep `engine/target/agy-status.md` up to date (overwrite it):
the job, what is done, what you are doing now, the latest numbers, and anything
you were refused permission for. The coordinator reads it every 30 minutes;
your final reply is only seen at the end.

## Reporting

End every job with: what is done, what is not, the exact commands that
reproduce each number, and surprises. The crate's README carries the same
numbers and an honest "Not done" list.

## State of the engine (2026-11-25)

Done and verified: net, encoding, url, html+dom, xml, css (yours), style with
CSS 2.1 additions, gfx and fonts, loader, the JavaScript parser, the
JavaScript interpreter core (`crates/js`, 37.28% of test262, 0 crashes),
regexp (yours), viewer and reftest tools. Being finished by Claude workers
when this was written: layout (`crates/layout`) and the start of the core
JavaScript library in `crates/js`; both are handed to you once they stop.

Queue, in order (each will come with its own brief):

1. BigInt and Date crates (your current job).
2. `crates/js` stage 1b library and RegExp objects on `feather-regexp`, then
   wiring `feather-bigint` and `feather-date` in.
3. Stage 2 of the interpreter: classes, generators, Proxy, Map, Set.
4. After layout: pictures decoded on demand at drawn size (`eng-image-memory`),
   the viewer's screenshots, the CSS2 reftest score, memory against Chrome.
5. Stage 3: Promise, async, modules. Then flex layout.
