#!/usr/bin/env bash
# Refuse a push that would give two ADR files the same number.
#
# Installed as .git/hooks/pre-push (shared by every worktree):
#   cp tools/adr-number-check.sh .git/hooks/pre-push
# Can also be run by hand before choosing a number: tools/adr-number-check.sh
#
# Sources, all read fresh at push time: the commits being pushed, origin/master
# after a fetch, and the docs/adr/ folder of every worktree on disk (tracked or
# not). Parallel sessions took the same ADR number three times while the rule
# lived only in a memory note; the third time the remote refs were stale.
set -u

legacy=" 0088 0123 "   # duplicates already on master before this check existed

if ! git fetch -q origin master 2>/dev/null; then
  echo "adr-number-check: 'git fetch origin master' failed; cannot check ADR numbers, push refused." >&2
  exit 1
fi

refs="origin/master HEAD"
if [ ! -t 0 ]; then   # pre-push: stdin lists "<local ref> <local sha> <remote ref> <remote sha>"
  while read -r _ sha _ _; do
    case $sha in (*[!0]*) refs="$refs $sha" ;; esac
  done
fi

names=$(
  for r in $refs; do git ls-tree --name-only "$r" docs/adr/ 2>/dev/null; done | sed 's#^docs/adr/##'
  git worktree list --porcelain | sed -n 's/^worktree //p' | while IFS= read -r wt; do
    [ -d "$wt/docs/adr" ] && ls "$wt/docs/adr"
  done
)

dups=$(printf '%s\n' "$names" | grep -E '^[0-9]{4}-.*\.md$' | sort -u \
  | awk -F- '{print $1}' | sort | uniq -d \
  | while read -r n; do case $legacy in (*" $n "*) ;; (*) echo "$n" ;; esac; done)

if [ -n "$dups" ]; then
  echo "adr-number-check: ADR number(s) used by more than one file:" >&2
  for n in $dups; do
    printf '%s\n' "$names" | grep -E "^$n-" | sort -u | sed 's/^/  /' >&2
  done
  echo "Renumber the new ADR to the next free number (and its code refs) before pushing." >&2
  exit 1
fi
exit 0
