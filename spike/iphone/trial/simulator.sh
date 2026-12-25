#!/usr/bin/env bash
# Everything of the trial that is not ScreenCaptureKit: the page, the encoder,
# opening it again after it was taken away, the report.
set -euo pipefail
cd "$(dirname "$0")"
mkdir -p seen
xcodebuild -project Trial.xcodeproj -target Trial -sdk iphonesimulator -configuration Release \
  SYMROOT="$PWD/out" ARCHS=arm64 build | grep -E "error|BUILD"

udid="$(xcrun simctl list devices available --json \
  | jq -r '[.devices | to_entries[] | select(.key | contains("iOS-27")) | .value[]
      | select(.name | startswith("iPhone"))] | last | .udid')"
xcrun simctl boot "$udid"
xcrun simctl bootstatus "$udid" -b | tail -1
xcrun simctl install "$udid" out/Release-iphonesimulator/Trial.app
xcrun simctl launch "$udid" io.insigmo.lumepeer.trial
sleep 25
xcrun simctl io "$udid" screenshot seen/page.png
cp "$(xcrun simctl get_app_container "$udid" io.insigmo.lumepeer.trial data)"/Documents/trial-*.txt seen/
cat seen/trial-*.txt
grep -q "кодировщик отказал" seen/trial-*.txt
grep -q "открыт заново и работает" seen/trial-*.txt
grep -q "закодировано [1-9]" seen/trial-*.txt
