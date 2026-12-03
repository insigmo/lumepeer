---
name: refactor-dead-code-optimizer
description: Behaviour-preserving cleanup and optimisation pass over the lumepeer repository (Rust workspace, services/, the Tauri app apps/desktop, scripts, CI). Removes dead and duplicated code, unused dependencies, features, flags and files; simplifies without changing behaviour; and fixes measured memory/CPU/disk/speed bottlenecks (hot paths, allocations, copies, extra threads, locks, binary size, start-up time). Use when asked to "clean up", "remove dead code", "drop unused deps", "refactor without changing behaviour", "make it faster/leaner" or to run a repository-wide refactoring audit.
---

# Refactor: dead code, duplication, dependencies, hot spots

A cleanup pass is only worth landing if nothing a user can observe changes and
every claim in the commit message can be checked. This skill is the procedure
for that pass in lumepeer. It is not a redesign skill: if a change needs a
protocol, licence or UI decision, it is out of scope and goes into the report.

## Hard rules

1. **Behaviour is preserved.** The project's checks are green before the first
   edit and after every commit. Record the "before" run; a red baseline is
   reported, not "fixed" by this pass.
2. **A removal is proven by a search of every reference, not by a compiler
   warning alone.** `dead_code` warnings miss items used only under another
   OS or feature. Before deleting an item, search for its name in all of:
   - every `#[cfg(...)]` branch: `target_os = "windows" | "macos" | "linux"`,
     `unix`, `test`, every Cargo feature (`grep -rn 'feature = "'`);
   - `apps/desktop/src-tauri/build.rs` `COMMANDS`, `capabilities/*.json`,
     `permissions/`, the `generate_handler!` list, and the TypeScript
     `invoke("name")` call sites (`ci/ipc-contract.mjs` checks the pairing);
   - `apps/desktop/src/**/*.ts` (including `*.test.ts`), `e2e/`, `tests/`,
     `tools/`, `ci/`, `.github/workflows/`, `Taskfile.yml`, `install.*`,
     `deploy/`, `docs/` (an ADR may name the item as deliberately kept);
   - `.claude/skills/*/SKILL.md` and other sessions' fresh commits: a
     dependency or helper nothing imports *yet* may be what a sibling skill
     tells new code to use (the QA skill prescribes `@testing-library/dom`
     for role/label queries). Prescribed counts as referenced; re-check
     after every merge of `origin/master`;
   - serialised names: a field or enum variant that crosses the wire
     (`postcard`, `serde_json`) or is persisted on disk is **protocol**, even
     if nothing reads it now. Removing or reordering it breaks peers on
     released versions. Leave it.
3. **Code that cannot be built here is removed only when no reference exists
   anywhere.** macOS code cannot be compiled on this machine. Linux code can be
   checked in WSL Debian (see project memory, "Linux build envs"). If a
   macOS-only item looks dead but has any caller under `cfg(target_os =
   "macos")`, leave it.
4. **Every "faster / smaller / less memory" claim carries a measurement**
   taken the same way before and after (same build profile, same input, same
   machine, several runs, median). No number, no claim: the change may still
   land as a simplification, described as such.
5. **Small, reviewable commits.** One concern per commit (one dependency, one
   dead module, one hot path). The message says what was removed or changed,
   how it was proven unused or how it was measured.
6. **Owner decisions stay.** Anything that `docs/release-readiness/`, an ADR,
   or a code comment says is kept on purpose (feature flags kept for a later
   release, compatibility shims for released versions, licence code that is
   dormant until a broker URL is set) is not dead. Quote the reason in the
   report.
7. **Not this skill's zone:** visible UI (layout, styles, copy, translations),
   legal texts, the wire protocol, licensing behaviour, and compatibility with
   released versions.

## Procedure

### 1. Baseline

Run what CI runs (`.github/workflows/ci.yml` is the source of truth):

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --keep-going -j 4 -- -D warnings
cargo test --workspace -j 4 --no-fail-fast
cd apps/desktop; npm run typecheck; npm test; npm run ipc-contract
```

Note which tests already fail. On this machine use the shared
`CARGO_TARGET_DIR`, `-j 4`, and the NASM/Perl environment from project memory;
a fresh worktree also needs the sidecar binaries in `src-tauri/binaries/`.

### 2. Inventory (read-only)

| Area | Tool | What to look for |
|---|---|---|
| Rust dependencies | `cargo machete`, `cargo shear` (stable); `cargo udeps` needs nightly | unused `[dependencies]`, `[dev-dependencies]`, `[build-dependencies]`, workspace deps no member uses |
| Rust features | `grep` over `Cargo.toml` `[features]` vs `cfg(feature = ...)` and CI command lines | features nothing enables and nothing tests |
| Rust items | `cargo clippy` with `-W dead_code -W unused` on every OS/feature set CI uses; `grep` the item name | `pub` items with no callers outside their own tests (`pub` hides them from `dead_code`) |
| Duplication | `grep` for repeated helpers, near-identical functions across crates | the same parsing/formatting/conversion written twice |
| TypeScript | `npx knip` (or `npx ts-prune`) in `apps/desktop` | unused exports, files, dependencies, devDependencies |
| Files | `git ls-files` vs references | scripts, fixtures, assets, docs pointing at removed code |
| CI | workflows | steps for removed crates/features, duplicate jobs |

Treat each tool hit as a **candidate**. Tool false positives are common:
`cargo machete` misses macro-only uses (`serde` derives through re-exports,
`tracing` via macros), build-script uses, and `cfg`-gated uses. Confirm by
rule 2, then by building with the dependency removed on every target CI
builds.

### 3. Hot-spot search

Look where the product spends time, not where code looks slow:

- per-frame paths: capture → encode → send → receive → decode → present;
  audio callbacks; input injection; IPC handlers called per frame;
- allocations and copies per frame (`Vec::new`/`to_vec`/`clone` of frame
  buffers, `format!` in hot loops, `String` building for logs below the
  active level);
- locks held across `.await` or across I/O, `Mutex` where an atomic or a
  channel is enough, busy loops and short sleeps polling for state;
- extra threads / runtimes (`std::thread::spawn` per item, a new tokio
  runtime per call);
- start-up: work done before the first window, synchronous disk/network
  calls on the main thread;
- binary and bundle size: `cargo bloat --release --crates` (if installed),
  `vite build` output sizes, `opt-level`/`lto`/`codegen-units`/`strip`
  profile settings.

Measure first: a `criterion`/`#[bench]`-free micro-benchmark as an
`#[ignore]`d test with `std::time::Instant`, a release build's start-up time,
`Get-Process` working set, file sizes. Write the "before" number down before
changing code. Keep or discard each experiment by its number. For a deeper
profile-driven loop, `optimization-suite:ln-31-performance-optimizer` applies.

### 4. Change

Order: dependencies → dead files/modules → dead items → duplication → hot
spots. After each step, build and test the affected crates on every
configuration CI builds for them (feature sets in `ci.yml`), then commit.

### 5. Land

Commit on the worktree branch, `git fetch origin`, merge `origin/master`,
resolve conflicts keeping master's newer logic plus this change, re-run the
full check set on the merged tree, then `git push origin HEAD:master` (no
force, no `--no-verify`). Repeat on a rejected push.

### 6. Report

Three lists: **removed** (what, and how it was proven unused), **sped up /
shrunk** (before → after with the method), **left in place** (what looked
dead or slow and why it stays: protocol, owner decision, unbuildable here,
no measurable gain).

## Traps seen in this repository

- `dead_code` is silent for `pub` items in library crates; a workspace-wide
  name search is the only proof.
- A new or removed Tauri command must change `build.rs` `COMMANDS` too, or the
  capability check fails at runtime, not at compile time.
- Plain `cargo test` on Windows has no capture backend: capture tests take the
  degraded branch, so a green run there does not prove a media change.
- Every build dirties `Cargo.lock`; never `cargo update` broadly to "clean
  up" — it re-resolves unrelated edges.
- Scripts in this repo are CRLF; a search-and-replace with LF anchors silently
  matches nothing. Detect the line ending per file before editing.
- `cargo machete` reports by name only; it was right about every hit here,
  but feature-only and `cfg`-gated uses still need the grep of rule 2.
  Narrowing a workspace dependency's features to the one member that needs
  them (`sqlx` `macros`/`migrate` to the broker) shrinks the per-package
  build (`cargo tree -p <pkg>`), not a `--workspace` build, where features
  unify.
- The frame-poll path (`slot_for_poll` → `encode_view_response`) is the
  pattern to look for: a clone into an intermediate struct followed by a
  copy into the output buffer. Return a borrow and copy once.
- `network::tests` actor tests bind real local endpoints and can fail under
  a parallel full-workspace load; re-run the single test before blaming a
  change.
- A measurement is a throwaway `#[ignore]` integration test with
  `Instant`, several runs, median, before and after on the same profile;
  delete it before committing and put the numbers in the commit message.
- `wsl -d Debian` can hang with `WSAETIMEDOUT` while another session uses
  it; never `wsl --shutdown` (it kills their builds). Fall back to the CI
  Linux jobs and say so.
