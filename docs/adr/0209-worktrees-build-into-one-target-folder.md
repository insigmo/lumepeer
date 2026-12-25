# ADR 0209: Worktrees build into one target folder

Date: 2026-12-25. Status: accepted.

## Context

Work here runs in git worktrees, several at a time. The SDKs (Rust, Android,
Gradle) and libaom are kept once per machine, but every worktree built into a
`target/` of its own, and each of those holds the same compiled dependencies
again: the main checkout's `target/debug/deps` was 10.4 GB, of which our own
crates were 2.6 GB. The disk was at 99 %.

A shared `CARGO_TARGET_DIR` was already possible by hand, through variables that
had to be sourced in every shell, so mostly it was not used. It also has a trap:
cargo names a workspace crate by its path inside the workspace, which is the
same in every worktree, and calls it fresh by file time. Tried on
`lumepeer-terminal`: built in one worktree right after another, it is reported
`Fresh` although the sources differ, and the wrong branch's code is linked.

## Decision

- `tools/worktree-setup.sh` writes an untracked `.cargo/config.toml` into the
  worktree, with the main checkout's `target/` as `target-dir`. No variable has
  to be set. NASM's path is in the same file.
- Each worktree gets a slot number, and with it a `codegen-units` of its own for
  every workspace crate. That changes the crates' names, so no worktree sees
  another's; dependencies keep theirs and are shared. The slot of a removed
  worktree is given to the next one, so copies of our crates do not pile up.
- Incremental compilation is off in worktrees; its folders grew by gigabytes.
- A `post-checkout` hook runs this on `git worktree add`. It is installed once
  per clone with `tools/worktree-setup.sh --install-hook`.
- Scripts that read finished files ask cargo where they are
  (`ci/target-dir.mjs`) instead of assuming `target/`.

Not done: cargo's `build-dir`, which would share the intermediate files and
leave the finished programs in each worktree. The integration tests and
tauri-build look for the sidecars beside the intermediate files, and would find
another worktree's.

## Consequences

- Two builds at once, in any two worktrees, wait for each other.
- `target/debug/lumepeer-desktop.exe` belongs to whoever built last. Build right
  before running it, and do not leave it running: Windows locks the file, and
  the next build in any worktree fails.
- `cargo clean` in one worktree empties the folder for all of them.
