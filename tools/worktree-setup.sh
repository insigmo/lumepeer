#!/usr/bin/env bash
# Prepare a fresh git worktree of lumepeer for building and testing.
#
#   git worktree add <path> -b <branch> && tools/worktree-setup.sh <path>
#   source <path>/.worktree-env      # in every shell that builds there
#
# The prerequisites below were each learned the hard way, one baseline build
# at a time, while they sat in separate memory notes: a note per prerequisite
# is read but not executed. Running this right after `git worktree add` makes
# the first expensive build start with all of them in place.
#
# 1. The gitignored tauri externalBin sidecars (apps/desktop/src-tauri/binaries)
#    are copied from the main checkout; without them tauri-build fails.
# 2. NASM: lumepeer-aom-sys needs it and the Bash tool's PATH has none.
# 3. A per-worktree hash for the workspace crates, so parallel worktrees that
#    share one CARGO_TARGET_DIR do not link each other's builds and report
#    them Fresh (external dependencies stay shared).
# 4. npm install in apps/desktop dirties package-lock.json; it is reverted.
set -eu

wt=$(cd "${1:-.}" && pwd)
main=$(git -C "$wt" worktree list --porcelain | sed -n '1s/^worktree //p')
[ -n "$main" ] || { echo "worktree-setup: cannot find the main checkout" >&2; exit 1; }
if [ "$(cd "$main" && pwd)" = "$wt" ]; then
  echo "worktree-setup: $wt is the main checkout; run it on a linked worktree" >&2; exit 1
fi

bin=apps/desktop/src-tauri/binaries
mkdir -p "$wt/$bin"
n=0
for f in "$main/$bin"/*; do
  [ -f "$f" ] || continue
  [ -e "$wt/$bin/$(basename "$f")" ] || { cp "$f" "$wt/$bin/"; n=$((n + 1)); }
done
echo "sidecars copied: $n"

env="$wt/.worktree-env"
: > "$env"
for nasm in "$LOCALAPPDATA/bin/NASM/nasm.exe" /c/Users/*/AppData/Local/bin/NASM/nasm.exe "$(command -v nasm || true)"; do
  if [ -n "$nasm" ] && [ -x "$nasm" ]; then echo "export NASM='$nasm'" >> "$env"; break; fi
done
# codegen-units changes lumepeer-core's metadata hash, and every workspace crate
# that depends on it follows; one value per worktree, derived from its path.
cu=$(( 200 + $(printf '%s' "$wt" | cksum | cut -d' ' -f1) % 50 ))
echo "export LUMEPEER_CARGO_ISOLATE='--config profile.dev.package.lumepeer-core.codegen-units=$cu'" >> "$env"
if [ "$(uname -o 2>/dev/null)" = "Msys" ]; then
  # Until ADR 0169's asInvoker manifest lands everywhere, desktop test binaries need the shim.
  echo "export __COMPAT_LAYER=RunAsInvoker" >> "$env"
fi

if [ -f "$wt/apps/desktop/package.json" ] && [ ! -d "$wt/apps/desktop/node_modules" ]; then
  (cd "$wt/apps/desktop" && npm install --no-audit --no-fund >/dev/null)
  git -C "$wt" checkout -- apps/desktop/package-lock.json 2>/dev/null || true
  echo "npm install done, package-lock.json reverted"
fi

echo "wrote $env:"
sed 's/^/  /' "$env"
echo "build with: cargo test \$LUMEPEER_CARGO_ISOLATE ... (after: source $env)"
