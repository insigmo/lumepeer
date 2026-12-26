#!/usr/bin/env bash
# Re-runs the unfinished jobs of a release-macos.yml or mobile.yml run, if all
# that went wrong is that GitHub had no Mac for them (ADR 0210).
#
#   bash ci/retry-macos-run.sh <run id> [release tag]
#
# Needs GH_TOKEN (actions: write) and GITHUB_REPOSITORY.
set -euo pipefail

RUN="$1"
TAG="${2:-}"

# The run that asked for this is still finishing its last jobs.
until [[ "$(gh run view "${RUN}" --repo "${GITHUB_REPOSITORY}" --json status --jq .status)" == completed ]]; do
  sleep 10
done

# A job nobody picked up ends as cancelled without a single step. Anything
# else that is red has a reason a second attempt would only repeat.
BROKEN="$(gh run view "${RUN}" --repo "${GITHUB_REPOSITORY}" --json jobs --jq \
  '[.jobs[] | select(.conclusion == "failure" or (.conclusion == "cancelled" and (.steps | length) > 0)) | .name] | join(", ")')"
if [[ -n "${BROKEN}" ]]; then
  echo "::notice::not retried, these jobs ran and failed: ${BROKEN}"
  exit 0
fi

# Macs are what is short: an older release does not compete for them with the
# one people download.
NEWEST="$(gh api "repos/${GITHUB_REPOSITORY}/releases?per_page=10" \
  --jq '[.[] | select(.tag_name | startswith("v"))][0].tag_name')"
if [[ -n "${TAG}" && "${NEWEST}" != "${TAG}" ]]; then
  echo "::notice::not retried, ${NEWEST} is out and has a Mac build of its own coming"
  exit 0
fi

gh run rerun "${RUN}" --repo "${GITHUB_REPOSITORY}" --failed
echo "asked for another attempt at run ${RUN} ${TAG}"
