#!/usr/bin/env bash
# Runs the whole measurement and puts the display back as it was.
#
#   tools/hdr-spike/run.sh           both halves, HDR on
#   HDR=0 tools/hdr-spike/run.sh     both halves with the display as it is
set -euo pipefail
cd "$(dirname "$0")"
target="${CARGO_TARGET_DIR:-target}"
CARGO_TARGET_DIR="${target}" cargo build --quiet
spike="${target}/debug/hdr-spike.exe"
play="${target}/hdr-spike-clip"
[ -f "${play}/clip.json" ] || py -3 clip.py "${play}"
cp page.html "${play}/"

was="$("${spike}" state)"
echo "before: ${was}"
if [ "${HDR:-1}" = 1 ] && [[ "${was}" == *"on=0"* ]]; then
  level="$(sed -E 's/.*sdr-white=([0-9.]+).*/\1/' <<< "${was}")"
  trap '"${spike}" white "${level}" || true; "${spike}" set off' EXIT
  "${spike}" set on
fi
for white in ${WHITES:-80 200}; do
  if [[ "$("${spike}" state)" == *"on=1"* ]]; then "${spike}" white "${white}"; fi
  timeout 20 "${spike}" host || echo "host: exit $?"
  timeout 60 "${spike}" guest "${play}" || echo "guest: exit $?"
done
