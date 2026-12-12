# 0184. Faster builds: a kept libaom, parallel codegen, a smaller CI cache

Date: 2026-12-12

## Context

A release took 20 to 58 minutes. Measured on 2026-12-12:

- The six release rows found no cache. The repository's 10 GB of Actions cache
  was taken by ci.yml's debug caches alone, so every row built from nothing.
- libaom was compiled again by every worktree, cargo profile and CI job: it is
  a workspace crate, which `rust-cache` does not keep. With Visual Studio's
  generator it also compiled one file at a time (137 s on 16 cores).
- A release build compiled each crate on one core (`codegen-units = 1`).
- macOS ran the tests one at a time (488 s of an 879 s job).

## Decision

- `lumepeer-aom-sys` keeps what a libaom build installs under
  `~/.cargo/lumepeer-libaom` (`LUMEPEER_AOM_CACHE`), keyed on the source, the
  build script, the target, the compiler and nasm, and copies it from there.
  CI carries that directory with `actions/cache`. No binary is committed.
- libaom is built with Ninja on x86-64 Windows when `ninja` is on PATH.
- `codegen-units = 16`; thin LTO stays.
- Dev builds keep line numbers for the workspace and no debug info for
  dependencies; CI keeps none.
- Windows and macOS run clippy and the tests as separate jobs; macOS runs two
  tests at a time; only master saves caches.

## Consequences

- libaom: 65 s from nothing with Ninja, 2 s from the kept copy.
- The shipped binary may be a little larger and slower in Rust hot paths than
  with one codegen unit; libaom and libopus are built by CMake and unaffected.
- A CI panic backtrace has no line numbers; the panic message still does.
- Workspace crates are still compiled by every CI run: cargo judges them by
  file time, which a checkout renews, and each release changes their version,
  which defeats a compiler cache too.
