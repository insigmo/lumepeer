#!/usr/bin/env bash
# Deletes the Actions caches of master that a newer one has replaced; why, and
# what counts as replaced, is above the `prune-caches` job of release.yml.
#
#   bash ci/prune-caches.sh
#
# Needs GH_TOKEN (actions: write) and GITHUB_REPOSITORY.
set -euo pipefail

declare -A NEWEST
while IFS=$'\t' read -r ID KEY; do
  KIND="${KEY%-*}"
  KIND="${KIND%-*}"
  if [[ -z "${NEWEST[${KIND}]:-}" ]]; then
    NEWEST[${KIND}]="${KEY}"
    continue
  fi
  echo "deleting ${KEY} (superseded by ${NEWEST[${KIND}]})"
  gh cache delete "${ID}" --repo "${GITHUB_REPOSITORY}" || echo "::warning::could not delete ${KEY}"
done < <(gh cache list --repo "${GITHUB_REPOSITORY}" --ref refs/heads/master \
           --sort created_at --order desc --limit 500 --json id,key \
         | jq -r '.[] | [.id, .key] | @tsv')
gh api "repos/${GITHUB_REPOSITORY}/actions/cache/usage" \
  --jq '"\(.active_caches_count) caches, \(.active_caches_size_in_bytes / 1048576 | floor) MB"'
