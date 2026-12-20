#!/usr/bin/env bash
# Switches H.265 off (or lifts that) on every installed copy, through the
# update manifests the clients already read (ADR 0190, docs/h265-remote-off.md).
#
#   tools/h265-switch.sh off | on | show
#
# Needs `gh` signed in with write access to the repository, and `jq`. Changes
# only the top-level `h265` field of latest.json on the latest stable release
# and of beta.json on the rolling `beta` release; everything else in the two
# files is left as it is.
set -euo pipefail

ACTION="${1:-}"
case "${ACTION}" in
  off) VALUE=false ;;
  on) VALUE=true ;;
  show) VALUE= ;;
  *) echo "usage: $0 off|on|show" >&2; exit 2 ;;
esac

WORK="$(mktemp -d)"
trap 'rm -rf "${WORK}"' EXIT

STABLE_TAG="$(gh release view --json tagName --jq .tagName)"

# <release tag>:<asset name>
for PAIR in "${STABLE_TAG}:latest.json" "beta:beta.json"; do
  TAG="${PAIR%%:*}"
  NAME="${PAIR#*:}"
  gh release download "${TAG}" --pattern "${NAME}" --dir "${WORK}" --clobber
  FILE="${WORK}/${NAME}"
  echo "${TAG}/${NAME}: h265 = $(jq -c '.h265 // "not set"' "${FILE}")"
  if [[ -z "${VALUE}" ]]; then
    continue
  fi
  jq --argjson h265 "${VALUE}" '. + {h265: $h265}' "${FILE}" > "${FILE}.new"
  # The rest of the manifest must come out unchanged.
  if ! diff <(jq -S 'del(.h265)' "${FILE}") <(jq -S 'del(.h265)' "${FILE}.new") >/dev/null; then
    echo "refusing: the rewrite changed more than the h265 field" >&2
    exit 1
  fi
  mv "${FILE}.new" "${FILE}"
  gh release upload "${TAG}" "${FILE}" --clobber
  echo "${TAG}/${NAME}: h265 = ${VALUE} uploaded"
done
