#!/usr/bin/env bash
# What the SDK itself says. Nothing here fails the run: each line is an answer.
set -uo pipefail
cd "$(dirname "$0")"
xcodebuild -version
sdk="$(xcrun --sdk iphoneos --show-sdk-path)"
sim="$(xcrun --sdk iphonesimulator --show-sdk-path)"
echo "device $(xcrun --sdk iphoneos --show-sdk-version), simulator $(xcrun --sdk iphonesimulator --show-sdk-version)"
kit=System/Library/Frameworks/ScreenCaptureKit.framework
ls -d "$sdk/$kit" "$sim/$kit"

echo "=== link for 16.4"
for at in iphoneos:arm64-apple-ios16.4 iphonesimulator:arm64-apple-ios16.4-simulator; do
  echo "--- $at"
  xcrun --sdk "${at%%:*}" swiftc -target "${at#*:}" -emit-library -o /tmp/show.dylib Show.swift \
    && otool -l /tmp/show.dylib | grep -A2 "cmd LC_LOAD.*DYLIB" | grep "cmd LC\|name"
done

echo "=== what an iPhone's configuration takes"
for p in \
  'minimumFrameInterval = CMTime(value: 1, timescale: 30)' \
  'pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange' \
  'width = 2' 'height = 2' 'queueDepth = 3' 'showsCursor = true' \
  'scalesToFit = true' 'preservesAspectRatio = true' \
  'colorMatrix = "" as CFString' 'capturesAudio = true' \
  'captureMicrophone = true' 'sourceRect = .zero' \
  'captureResolution = .nominal' 'excludesCurrentProcessAudio = true' \
  'captureDynamicRange = .SDR' 'sampleRate = 48000'; do
  printf 'import CoreMedia\nimport ScreenCaptureKit\n@available(iOS 27.0, *) func f(_ c: SCStreamConfiguration) { c.%s }\n' "$p" > /tmp/p.swift
  why="$(xcrun --sdk iphoneos swiftc -target arm64-apple-ios27.0 -typecheck /tmp/p.swift 2>&1 | grep error: | head -1)"
  echo "${p%% *}: ${why:-yes}"
done

echo "=== ReplayKit"
grep -rn "DEPRECATED" "$sdk/System/Library/Frameworks/ReplayKit.framework/Headers" | head -12
echo "=== headers"
for h in SCError SCContentSharingPicker SCStream; do
  echo "--- $h"
  cat "$sdk/$kit/Headers/$h.h"
done
