#!/usr/bin/env bash
# Uploads files to a published release one at a time, with a widening gap
# between attempts: the release API answers a crowd with 5xx errors (see the
# `publish` job of release.yml). `--clobber` replaces whatever half an asset a
# failed attempt left behind.
#
#   bash ci/upload-release-assets.sh <tag> <file>...
#
# Needs GH_TOKEN and GITHUB_REPOSITORY.
set -uo pipefail

TAG="$1"
shift

for FILE in "$@"; do
  NAME="$(basename "${FILE}")"
  for ATTEMPT in 1 2 3 4 5; do
    if gh release upload "${TAG}" "${FILE}" --repo "${GITHUB_REPOSITORY}" --clobber; then
      echo "uploaded ${NAME}"
      break
    fi
    if [[ "${ATTEMPT}" -eq 5 ]]; then
      echo "::error::giving up on ${NAME} after ${ATTEMPT} attempts" >&2
      exit 1
    fi
    DELAY=$((ATTEMPT * 30))
    echo "attempt ${ATTEMPT} on ${NAME} failed, retrying in ${DELAY}s"
    sleep "${DELAY}"
  done
done
