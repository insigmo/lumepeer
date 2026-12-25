#!/usr/bin/env bash
# Prepare a git worktree of lumepeer for building and testing.
#
#   tools/worktree-setup.sh --install-hook     # once per clone
#   tools/worktree-setup.sh <path>             # by hand, with npm install too
#   source <path>/.worktree-env                # in every shell that tests there
#
# With the hook installed, `git worktree add` runs the build part by itself
# (`--build-only`), whoever creates the worktree.
#
# 1. One target folder: the worktree gets its own ignored .cargo/config.toml
#    that sends cargo to the main checkout's target/, so dependencies are
#    compiled and stored once and a removed worktree leaves nothing behind.
# 2. Cargo names a workspace crate by its path inside the workspace, which is
#    the same in every worktree, so in one folder it would take another
#    branch's build for this one's. Each worktree therefore has a slot: a
#    codegen-units value of its own, which changes the crates' names. A freed
#    slot is given out again, so the folder holds as many copies of our crates
#    as there are worktrees at once. A crate added later that depends on none
#    of the listed ones needs this script run again.
# 3. The gitignored tauri externalBin sidecars (apps/desktop/src-tauri/binaries)
#    are copied from the main checkout; without them tauri-build fails.
# 4. NASM: lumepeer-aom-sys needs it and the Bash tool's PATH has none.
# 5. npm install in apps/desktop dirties package-lock.json; it is reverted.
#
# The finished programs (target/debug/lumepeer-desktop.exe) are shared as well:
# the last build wins, so build right before running one. Two builds at once
# wait for each other.
set -eu

# Set by git for a hook; they would point every git call below at one worktree.
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_PREFIX

if [ "${1:-}" = "--install-hook" ]; then
  hook="$(git rev-parse --path-format=absolute --git-common-dir)/hooks/post-checkout"
  if [ -e "$hook" ] && ! grep -q worktree-setup "$hook"; then
    echo "worktree-setup: $hook exists and is not ours; add the call by hand" >&2; exit 1
  fi
  cat > "$hook" <<'HOOK'
#!/usr/bin/env bash
# Installed by tools/worktree-setup.sh --install-hook. Never fails a checkout.
wt=$(pwd)
main=$(git worktree list --porcelain | sed -n '1s/^worktree //p')
[ -f "$wt/.git" ] && [ ! -e "$wt/.cargo/config.toml" ] && [ -f "$main/tools/worktree-setup.sh" ] || exit 0
bash "$main/tools/worktree-setup.sh" --build-only "$wt" >&2 ||
  echo "worktree-setup failed: this worktree builds into its own target/" >&2
exit 0
HOOK
  chmod +x "$hook"
  # A worktree on a branch older than the .gitignore entry must not commit it.
  exclude="$(dirname "$hook")/../info/exclude"
  grep -qsxF /.cargo/config.toml "$exclude" || { mkdir -p "$(dirname "$exclude")"; echo /.cargo/config.toml >> "$exclude"; }
  echo "installed $hook"
  exit 0
fi

build_only=
if [ "${1:-}" = "--build-only" ]; then build_only=1; shift; fi

wt=$(cd "${1:-.}" && pwd)
main=$(git -C "$wt" worktree list --porcelain | sed -n '1s/^worktree //p')
[ -n "$main" ] || { echo "worktree-setup: cannot find the main checkout" >&2; exit 1; }
if [ "$(cd "$main" && pwd)" = "$wt" ]; then
  echo "worktree-setup: $wt is the main checkout; run it on a linked worktree" >&2; exit 1
fi

nasm=
for candidate in "${LOCALAPPDATA:-}/bin/NASM/nasm.exe" /c/Users/*/AppData/Local/bin/NASM/nasm.exe "$(command -v nasm || true)"; do
  if [ -n "$candidate" ] && [ -x "$candidate" ]; then nasm=$candidate; break; fi
done
if [ -n "$nasm" ] && command -v cygpath >/dev/null; then nasm=$(cygpath -m "$nasm"); fi

config="$wt/.cargo/config.toml"
if [ -e "$config" ] && ! grep -q '^# worktree slot ' "$config"; then
  echo "worktree-setup: $config exists and is not ours" >&2; exit 1
fi
lock="$(git -C "$wt" rev-parse --path-format=absolute --git-common-dir)/worktree-setup.lock"
tries=0
until mkdir "$lock" 2>/dev/null; do
  tries=$((tries + 1))
  [ "$tries" -lt 50 ] || { echo "worktree-setup: $lock is held; delete it if no other setup is running" >&2; exit 1; }
  sleep 0.2
done
trap 'rmdir "$lock" 2>/dev/null || true' EXIT
slot=$(sed -n 's/^# worktree slot //p' "$config" 2>/dev/null || true)
if [ -z "$slot" ]; then
  taken=$(git -C "$wt" worktree list --porcelain | sed -n 's/^worktree //p' | while IFS= read -r other; do
    sed -n 's/^# worktree slot //p' "$other/.cargo/config.toml" 2>/dev/null || true
  done)
  slot=1
  while printf '%s\n' "$taken" | grep -qx "$slot"; do slot=$((slot + 1)); done
  # Cargo compares times: sources older than what the slot's last owner built
  # would pass for already compiled.
  git -C "$wt" ls-files -z | (cd "$wt" && xargs -0 touch -c --)
fi
mkdir -p "$wt/.cargo"
{
  echo "# worktree slot $slot"
  echo "# Written by tools/worktree-setup.sh, which says why. Not tracked."
  echo "[build]"
  echo "target-dir = \"$main/target\""
  echo "incremental = false"
  if [ -n "$nasm" ]; then printf '\n[env]\nNASM = "%s"\n' "$nasm"; fi
  # 256 and 16 are what the main checkout builds with.
  for profile in "dev $((256 + slot))" "release $((16 + slot))"; do
    printf '\n[profile.%s.package]\n' "${profile% *}"
    for manifest in "$wt"/crates/*/Cargo.toml "$wt"/apps/*/src-tauri/Cargo.toml "$wt"/tests/integration/Cargo.toml; do
      [ -f "$manifest" ] || continue
      name=$(sed -n 's/^name = "\([^"]*\)".*/\1/p' "$manifest" | head -1)
      echo "$name.codegen-units = ${profile#* }"
    done
  done
} > "$config.new"
mv "$config.new" "$config"
echo "cargo builds into $main/target (slot $slot)"

bin=apps/desktop/src-tauri/binaries
host=$(rustc -vV 2>/dev/null | sed -n 's/^host: //p')
mkdir -p "$wt/$bin"
n=0
for f in "$main/$bin"/*"$host"*; do
  [ -f "$f" ] || continue
  [ -e "$wt/$bin/$(basename "$f")" ] || { cp "$f" "$wt/$bin/"; n=$((n + 1)); }
done
echo "sidecars copied: $n"

env="$wt/.worktree-env"
: > "$env"
if [ -n "$nasm" ]; then echo "export NASM='$nasm'" >> "$env"; fi
if [ "$(uname -o 2>/dev/null)" = "Msys" ]; then
  # Until ADR 0169's asInvoker manifest lands everywhere, desktop test binaries need the shim.
  echo "export __COMPAT_LAYER=RunAsInvoker" >> "$env"
fi
echo "wrote $env"
[ -z "$build_only" ] || exit 0

if [ -f "$wt/apps/desktop/package.json" ] && [ ! -d "$wt/apps/desktop/node_modules" ]; then
  (cd "$wt/apps/desktop" && npm install --no-audit --no-fund >/dev/null)
  git -C "$wt" checkout -- apps/desktop/package-lock.json 2>/dev/null || true
  echo "npm install done, package-lock.json reverted"
fi
