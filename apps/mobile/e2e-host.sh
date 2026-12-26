#!/usr/bin/env bash
# Installs the debug build on the one device `adb` sees and has it show its
# screen to a guest: one on this machine that does as it is told
# (e2e-host.mjs), or with `pair` the same application on a second emulator,
# started here (e2e-pair.mjs). Leaves what both saw in e2e-out. For mobile.yml.
# On a phone at hand it opens the settings and turns the screen.
set -euo pipefail
cd "$(dirname "$0")/../.."
. apps/mobile/e2e-settle.sh
app=io.insigmo.lumepeer
apk=apps/mobile/src-tauri/gen/android/app/build/outputs/apk/universal/debug/app-universal-debug.apk
rig=tools/browser-spike/rig/target/release/browser-spike-rig
image='system-images;android-37.0;google_apis;x86_64'
out=e2e-out
mkdir -p "${out}"
host="$(adb get-serialno)"
second=emulator-5556
# Of a device that is not there `adb logcat` would wait for ever.
trap 'for device in $(adb devices | awk "\$2 == \"device\" { print \$1 }"); do
    adb -s "${device}" logcat -d > "${out}/${1:-host}-${device}.txt" || true
  done
  kill $(jobs -p) 2>/dev/null || true' EXIT

# What does not answer in time here is slow and not broken: no window about it
# over the one that is looked at.
prepare() {
  adb -s "$1" shell settings put global hide_error_dialogs 1
  adb -s "$1" install -r "${apk}"
  settle "$1"
  adb -s "$1" shell 'settings put system accelerometer_rotation 0
    settings put system user_rotation 0
    svc power stayon true
    logcat -c'
}

prepare "${host}"
# The person does this in the settings. Whether they can is not tried here.
adb -s "${host}" shell "settings put secure enabled_accessibility_services ${app}/${app}.Touch
  settings put secure accessibility_enabled 1"

if [ "${1:-}" = pair ]; then
  echo no | avdmanager create avd --force -n second --package "${image}" --device pixel_7
  "${ANDROID_HOME}/emulator/emulator" -port "${second#*-}" -avd second -no-window -no-audio \
    -no-boot-anim -gpu swiftshader_indirect > "${out}/second.log" 2>&1 &
  for _ in $(seq 100); do
    [ "$(adb -s "${second}" shell getprop sys.boot_completed 2>/dev/null)" = 1 ] && break
    sleep 3
  done
  echo "both run: $(nproc) processors, load $(cut -d' ' -f1-3 /proc/loadavg)"
  free -m
  prepare "${second}"
  # The policy of this very image keeps its decoder from the buffers it is
  # handed ("denied { read write } ... MessageQueue"): no page there decodes any
  # video. An Android that people hold has no such policy.
  # Busy as the machine is now, the device does not always take the first call.
  for _ in $(seq 20); do
    adb -s "${second}" root && break
    sleep 3
  done
  adb -s "${second}" wait-for-device
  adb -s "${second}" shell setenforce 0
  node apps/mobile/e2e-pair.mjs "${host}" "${second}" "${out}"
else
  adb -s "${host}" shell am start -W -n "${app}/.MainActivity"
  node apps/mobile/e2e-host.mjs "${host}" "${rig}" "${out}"
fi
