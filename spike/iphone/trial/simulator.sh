#!/usr/bin/env bash
# Everything of the trial that is not ScreenCaptureKit: the page, the encoder,
# opening it again after it was taken away, the report. Without that framework
# an older system does, and there are more Macs with one.
set -euo pipefail
cd "$(dirname "$0")"
mkdir -p seen
app=io.insigmo.lumepeer.trial
at() { echo "== $(date +%T) $*"; }

xcodebuild -version
udid="$(xcrun simctl list devices available --json \
  | jq -r '[.devices | to_entries[] | select(.key | contains("iOS-26")) | .value[]
      | select(.name | startswith("iPhone"))] | first | .udid')"
at build
xcodebuild -project Trial.xcodeproj -target Trial -sdk iphonesimulator -configuration Release \
  IPHONEOS_DEPLOYMENT_TARGET=26.0 SYMROOT="$PWD/out" ARCHS=arm64 build | grep -E "error|BUILD"
at boot
xcrun simctl boot "$udid"
xcrun simctl bootstatus "$udid" -b | tail -1
at install
xcrun simctl install "$udid" out/Release-iphonesimulator/Trial.app
seen="$(xcrun simctl get_app_container "$udid" "$app" data)/Documents"
at launch
xcrun simctl launch --stdout="$PWD/seen/out.txt" --stderr="$PWD/seen/err.txt" "$udid" "$app"
# The virtual Mac takes a minute and a half to start it.
for _ in $(seq 240); do
  grep -qs "| нагрев" "$seen"/trial-*.txt && grep -qs "открыт заново" "$seen"/trial-*.txt && break
  sleep 1
done
at seen
pgrep -fl Trial.app/Trial || echo "the application is not running"
cp ~/Library/Logs/DiagnosticReports/Trial* seen/ 2>/dev/null || true
cat seen/err.txt || true
cp "$seen"/trial-*.txt seen/
cat seen/trial-*.txt
grep -q "показ в фоне разрешён" seen/trial-*.txt
grep -q "кодировщик отказал" seen/trial-*.txt
grep -q "открыт заново и работает" seen/trial-*.txt
grep -q "закодировано [1-9]" seen/trial-*.txt
at screenshot
xcrun simctl io "$udid" screenshot seen/page.png
