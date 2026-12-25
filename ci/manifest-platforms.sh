#!/usr/bin/env bash
# Prints the `platforms` object of the updater manifest (ADR 0042) for the
# assets named, from the signatures already on the release. An asset without
# its `.sig` there is an error, not a gap in the manifest.
#
#   bash ci/manifest-platforms.sh <tag> <updater platform key>=<asset>...
#
# Needs GH_TOKEN, GITHUB_REPOSITORY and jq.
set -euo pipefail

TAG="$1"
shift

SIGS="$(mktemp -d)"
trap 'rm -rf "${SIGS}"' EXIT
gh release download "${TAG}" --repo "${GITHUB_REPOSITORY}" --pattern '*.sig' --dir "${SIGS}"

BASE="https://github.com/${GITHUB_REPOSITORY}/releases/download/${TAG}"
PLATFORMS='{}'
for ENTRY in "$@"; do
  KEY="${ENTRY%%=*}"
  ASSET="${ENTRY#*=}"
  if [[ ! -f "${SIGS}/${ASSET}.sig" ]]; then
    echo "::error::${TAG} has no ${ASSET}.sig — the build row that produces ${ASSET} did not upload it, so ${KEY} would be missing from the manifest" >&2
    exit 1
  fi
  PLATFORMS="$(jq \
    --arg key "${KEY}" \
    --arg signature "$(cat "${SIGS}/${ASSET}.sig")" \
    --arg url "${BASE}/${ASSET}" \
    '.[$key] = {signature: $signature, url: $url}' <<<"${PLATFORMS}")"
done
printf '%s\n' "${PLATFORMS}"
