#!/usr/bin/env bash
# Installs the debug build on the one device `adb` sees and goes through it
# with e2e.mjs, against a host with a synthetic screen on this machine. Leaves
# screenshots and logs in e2e-out. For mobile.yml, and for a phone at hand.
set -euo pipefail
cd "$(dirname "$0")/../.."
. apps/mobile/e2e-settle.sh
app=io.insigmo.lumepeer
apk=apps/mobile/src-tauri/gen/android/app/build/outputs/apk/universal/debug/app-universal-debug.apk
rig=tools/browser-spike/rig/target/release/browser-spike-rig
out=e2e-out
mkdir -p "${out}"

# The relay's address has to be true for the host here and for the device.
here="$(hostname -I | awk '{print $1}')"
export LUMEPEER_RELAY_URL="http://${here}:3340"
printf 'enable_relay = true\nhttp_bind_addr = "0.0.0.0:3340"\nenable_metrics = false\n' > "${out}/relay.toml"
iroh-relay --dev --config-path "${out}/relay.toml" > "${out}/relay.log" 2>&1 &
trap 'kill $(jobs -p) 2>/dev/null || true; adb logcat -d > "${out}/logcat.txt" || true' EXIT
sleep 1
"${rig}" host --film --talk 300 > "${out}/code.txt" 2> "${out}/host.log" &
for _ in $(seq 60); do grep -q lumepeer1 "${out}/code.txt" && break; sleep 0.5; done
code="$(head -1 "${out}/code.txt")"
[ -n "${code}" ] || { echo "no host"; cat "${out}/host.log"; exit 1; }

adb install -r "${apk}"
# The system's question is the person's to answer; older ones have none.
adb shell pm grant "${app}" android.permission.ACCESS_LOCAL_NETWORK || true
settle "$(adb get-serialno)"
adb logcat -c
# As a link opens it: the invite is in the form before anything is touched.
adb shell am start -W -a android.intent.action.VIEW -d "'lumepeer://c#${code}'" "${app}"
for _ in $(seq 60); do
  pid="$(adb shell pidof "${app}" | tr -d '\r')" && [ -n "${pid}" ] && break
  sleep 0.5
done
adb forward tcp:9222 "localabstract:webview_devtools_remote_${pid}"
E2E_ADB=adb E2E_SCREENSHOT="adb exec-out screencap -p" \
  node apps/mobile/e2e.mjs http://127.0.0.1:9222 "${code}" "${out}" --linked

# What the application says it did, from outside of it.
adb shell ls -l /sdcard/Download/ | tee "${out}/downloads.txt"
grep -q from-the-host "${out}/downloads.txt"

# A computer with a device password, for an application that knows nobody yet:
# the list, the password in the phone's keystore and its end (ADR 0217).
"${rig}" host --film --password 300 > "${out}/password-code.txt" 2> "${out}/password-host.log" &
for _ in $(seq 60); do grep -q lumepeer1 "${out}/password-code.txt" && break; sleep 0.5; done
adb shell pm clear "${app}"
adb shell pm grant "${app}" android.permission.ACCESS_LOCAL_NETWORK || true
adb shell am start -W -n "${app}/${app}.MainActivity"
pid="$(adb shell pidof "${app}" | tr -d '\r')"
adb forward tcp:9223 "localabstract:webview_devtools_remote_${pid}"
mkdir -p "${out}/password"
E2E_SCREENSHOT="adb exec-out screencap -p" node apps/mobile/e2e-password.mjs \
  http://127.0.0.1:9223 "$(head -1 "${out}/password-code.txt")" "${out}/password"
echo '--- the host'
tail -20 "${out}/host.log"
