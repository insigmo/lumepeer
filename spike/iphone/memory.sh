#!/usr/bin/env bash
# How much memory the product's host takes as an iOS process: on a simulated
# iPhone, with a synthetic 886x1920 screen, before a guest, with one, after it.
# Each number is phys_footprint, which is what iOS holds a process to.
set -uo pipefail
cd "$(dirname "$0")/../.."
rigs=tools/browser-spike/rig/target
phone=$rigs/aarch64-apple-ios-sim/release/browser-spike-rig
mac=$rigs/release/browser-spike-rig
out=e2e-out
mkdir -p "$out"

udid="$(xcrun simctl list devices available --json \
  | jq -r '[.devices | to_entries[] | select(.key | contains(".iOS-"))
      | {system: [.key | scan("[0-9]+") | tonumber], device: .value[]}
      | select(.device.name | startswith("iPhone"))]
    | sort_by(.system) | last | .device.udid')"
xcrun simctl boot "$udid"
xcrun simctl bootstatus "$udid" -b | tail -1
xcrun simctl list devices booted

export LUMEPEER_RELAY_URL="http://127.0.0.1:3340"
printf 'enable_relay = true\nhttp_bind_addr = "127.0.0.1:3340"\nenable_metrics = false\n' > "$out/relay.toml"
iroh-relay --dev --config-path "$out/relay.toml" > "$out/relay.log" 2>&1 &
trap 'kill $(jobs -p) 2>/dev/null || true' EXIT
sleep 2

look() { # what pid
  echo "## $1"
  footprint "$2" 2>/dev/null | grep -i "footprint" | head -4
  footprint "$2" > "$out/$1.footprint.txt" 2>&1
  vmmap --summary "$2" > "$out/$1.vmmap.txt" 2>&1
  heap "$2" 2>/dev/null | grep -m1 "total size\|All zones" || true
  ps -o rss=,%cpu= -p "$2"
}

run() { # name, command that starts the host
  local name="$1"; shift
  echo "=== $name"
  "$@" host --film 600 > "$out/$name.code" 2> "$out/$name.log" &
  local launcher=$!
  for _ in $(seq 120); do grep -q lumepeer1 "$out/$name.code" && break; sleep 0.5; done
  local code pid
  code="$(head -1 "$out/$name.code")"
  pid="$(pgrep -f 'browser-spike-rig host' | tail -1)"
  if [ -z "$code" ]; then echo "no host"; tail -20 "$out/$name.log"; kill "$launcher"; return; fi
  sleep 5
  look "$name-alone" "$pid"
  "$mac" guest "$code" 60 > "$out/$name.guest" 2> "$out/$name.guest.log" &
  sleep 20; look "$name-session-20s" "$pid"
  sleep 30; look "$name-session-50s" "$pid"
  sleep 20
  cat "$out/$name.guest"; tail -3 "$out/$name.guest.log"
  look "$name-after" "$pid"
  grep -i "encoder\|videotoolbox\|error\|warn" "$out/$name.log" | head -15
  kill "$pid" "$launcher" 2>/dev/null
  sleep 2
}

export RIG_PHONE=1 RUST_LOG=info SIMCTL_CHILD_RIG_PHONE=1 SIMCTL_CHILD_RUST_LOG=info
export SIMCTL_CHILD_LUMEPEER_RELAY_URL="$LUMEPEER_RELAY_URL"
run phone xcrun simctl spawn "$udid" "$PWD/$phone"
run mac "$mac"
