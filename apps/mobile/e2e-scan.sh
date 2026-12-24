#!/usr/bin/env bash
# Presses "Scan the QR code" in a release build on the one device `adb` sees and
# checks that the camera opens and closes again. e2e.mjs cannot do that: it
# needs a debug build, and only a release build is shrunk by R8, which once took
# out what the scanner finds by name. For mobile.yml, and for a phone at hand.
#
#   bash apps/mobile/e2e-scan.sh [the APK]
set -euo pipefail
cd "$(dirname "$0")/../.."
app=io.insigmo.lumepeer
apk="${1:-apps/mobile/src-tauri/gen/android/app/build/outputs/apk/universal/release/app-universal-release.apk}"
out=e2e-out
mkdir -p "${out}"
trap 'adb logcat -d > "${out}/scan-logcat.txt" || true; adb logcat -b crash -d | head -40 || true' EXIT

# Presses the middle of what says $1.
press() {
  local box
  for _ in $(seq 20); do
    adb shell uiautomator dump /sdcard/page.xml > /dev/null 2>&1 || true
    box="$(adb exec-out cat /sdcard/page.xml 2> /dev/null | tr '>' '\n' \
      | sed -n "s/.*\(text\|content-desc\)=\"$1\".*bounds=\"\[\([0-9]*\),\([0-9]*\)\]\[\([0-9]*\),\([0-9]*\)\]\".*/\2 \3 \4 \5/p" \
      | head -1)"
    if [ -n "${box}" ]; then
      read -r left top right bottom <<< "${box}"
      adb shell input tap "$(((left + right) / 2))" "$(((top + bottom) / 2))"
      echo "ok   pressed \"$1\""
      return
    fi
    sleep 1
  done
  echo "FAIL there is no \"$1\""
  exit 1
}

# Waits until the system says that the application holds the camera, or not.
camera() {
  local held
  for _ in $(seq 20); do
    held="$(adb shell dumpsys media.camera | sed -n '/^Active Camera Clients/,/^\]/p' | grep -c "${app}" || true)"
    if { [ "$1" = open ] && [ "${held}" -gt 0 ]; } || { [ "$1" = closed ] && [ "${held}" -eq 0 ]; }; then
      echo "ok   the camera is $1"
      return
    fi
    sleep 1
  done
  echo "FAIL the camera is not $1"
  adb exec-out screencap -p > "${out}/scan-failed.png"
  exit 1
}

adb install -r "${apk}"
adb shell pm grant "${app}" android.permission.CAMERA
adb logcat -c
adb shell am start -W -n "${app}/.MainActivity"
press "Scan the QR code"
camera open
started="$(adb shell pidof "${app}")"
sleep 3
adb exec-out screencap -p > "${out}/scan.png"
press "Cancel"
camera closed
[ "$(adb shell pidof "${app}")" = "${started}" ] || { echo "FAIL the application went away"; exit 1; }
echo "all of it works"
