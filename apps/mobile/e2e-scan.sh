#!/usr/bin/env bash
# Presses "Scan the QR code" in a release build on the one device `adb` sees and
# checks that the camera opens and closes again. e2e.mjs cannot do that: it
# needs a debug build, and only a release build is shrunk by R8, which once took
# out what the scanner finds by name. For mobile.yml, and for a phone at hand.
#
#   bash apps/mobile/e2e-scan.sh [the APK]
set -euo pipefail
cd "$(dirname "$0")/../.."
. apps/mobile/e2e-settle.sh
app=io.insigmo.lumepeer
apk="${1:-apps/mobile/src-tauri/gen/android/app/build/outputs/apk/universal/release/app-universal-release.apk}"
out=e2e-out
mkdir -p "${out}"

fail() {
  echo "FAIL $1"
  adb exec-out screencap -p > "${out}/scan-failed.png"
  adb logcat -b crash -d | head -40
  if adb logcat -d | grep "finishDrawing of relaunch.*${app}"; then
    echo "Android created the activity anew, and the scanner does not always live through that (ADR 0208)"
  fi
  exit 1
}
trap 'adb logcat -d > "${out}/scan-logcat.txt" || true' EXIT

# Whether the system says that the application holds the camera.
held() {
  adb shell dumpsys media.camera | sed -n '/^Active Camera Clients/,/^\]/p' | grep -q "${app}"
}

# Presses the page's first button until the camera is $1. By keyboard: the
# system sees nothing inside the page, and a place on the screen would change
# with every word above it.
press_until() {
  for _ in $(seq 6); do
    adb shell input keyevent KEYCODE_TAB
    adb shell input keyevent KEYCODE_ENTER
    # The camera library looks for a missing camera for six seconds before it
    # opens the one there is; a press before that would take the scan back.
    for _ in $(seq 12); do
      sleep 1
      [ "$(adb shell pidof "${app}" || true)" = "${started}" ] || fail "the application went away"
      if held; then now=open; else now=closed; fi
      if [ "${now}" = "$1" ]; then
        echo "ok   the camera is $1"
        return
      fi
    done
  done
  fail "the camera is not $1"
}

adb install -r "${apk}"
adb shell pm grant "${app}" android.permission.CAMERA
settle "$(adb get-serialno)"
adb logcat -c
adb shell am start -W -n "${app}/.MainActivity"
sleep 10
started="$(adb shell pidof "${app}")"
adb exec-out screencap -p > "${out}/scan-form.png"
press_until open
sleep 2
adb exec-out screencap -p > "${out}/scan.png"
press_until closed
adb exec-out screencap -p > "${out}/scan-after.png"
echo "all of it works"
