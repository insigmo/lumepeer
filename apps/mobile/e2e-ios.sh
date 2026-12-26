#!/usr/bin/env bash
# Starts a simulated iPhone with the simulator build of the application in it
# and goes through it with e2e.mjs, against a host with a synthetic screen on
# this Mac. Leaves screenshots and logs in e2e-out. For mobile.yml.
set -euo pipefail
cd "$(dirname "$0")/../.."
export E2E_BUNDLE=io.insigmo.lumepeer
rig=tools/browser-spike/rig/target/release/browser-spike-rig
out=e2e-out
mkdir -p "${out}"
app="$(find apps/mobile/src-tauri/gen/apple/build -name '*.app' -maxdepth 3 | head -1)"
[ -n "${app}" ] || { echo "no application was built"; exit 1; }

# The newest system the machine has: an older one spends minutes on its first start.
E2E_UDID="$(xcrun simctl list devices available --json \
  | jq -r '[.devices | to_entries[] | select(.key | contains(".iOS-"))
      | {system: [.key | scan("[0-9]+") | tonumber], device: .value[]}
      | select(.device.name | startswith("iPhone"))]
    | sort_by(.system) | last | .device.udid')"
export E2E_UDID
xcrun simctl boot "${E2E_UDID}"
xcrun simctl bootstatus "${E2E_UDID}" -b
# Nobody pushes anything here, but the service for it tries for ever and tells the
# system's log about it: half a processor of three. Where one of the two cannot be
# switched off, the check is only slower.
xcrun simctl spawn "${E2E_UDID}" launchctl bootout system/com.apple.apsd || true
if [ -n "${CI:-}" ]; then sudo mdutil -a -i off || true; fi
# After its first start the system indexes itself for minutes, and nothing else
# on the machine is answered in time.
for _ in $(seq 48); do
  load="$(sysctl -n vm.loadavg | awk '{ print int($2) }')"
  echo "load ${load}"
  [ "${load}" -lt 8 ] && break
  sleep 10
done

export LUMEPEER_RELAY_URL="http://127.0.0.1:3340"
printf 'enable_relay = true\nhttp_bind_addr = "127.0.0.1:3340"\nenable_metrics = false\n' > "${out}/relay.toml"
iroh-relay --dev --config-path "${out}/relay.toml" > "${out}/relay.log" 2>&1 &
appium > "${out}/appium.log" 2>&1 &
trap 'kill $(jobs -p) 2>/dev/null || true' EXIT
sleep 1
"${rig}" host --film --talk 900 > "${out}/code.txt" 2> "${out}/host.log" &
for _ in $(seq 60); do grep -q lumepeer1 "${out}/code.txt" && break; sleep 0.5; done
code="$(head -1 "${out}/code.txt")"
[ -n "${code}" ] || { echo "no host"; cat "${out}/host.log"; exit 1; }

xcrun simctl install "${E2E_UDID}" "${app}"
status=0
node apps/mobile/e2e.mjs http://127.0.0.1:4723 "${code}" "${out}" --linked || status=$?
echo '--- the host'
tail -20 "${out}/host.log"
[ "${status}" -eq 0 ] || exit "${status}"

# What the application says it did, from outside of it.
data="$(xcrun simctl get_app_container "${E2E_UDID}" "${E2E_BUNDLE}" data)"
ls -l "${data}/Documents" | tee "${out}/documents.txt"
grep -q from-the-host "${out}/documents.txt"
