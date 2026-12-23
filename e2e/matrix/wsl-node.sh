#!/usr/bin/env bash
# One node of the stand hosts-wsl.toml describes: two nodes inside WSL Debian,
# with nobody's screen, settings or installed client involved.
#
#     wsl -d Debian -u root -- bash e2e/matrix/wsl-node.sh <name> <display>
#
# Starts an X server of its own, then agent.py on it, with a home directory of
# its own: that is what gives the node its identity, data and pilot socket.
# Everything it started goes when the harness closes the agent.
#
# Root, because the wake test listens on port 9. Xorg with the `dummy` driver
# (package xserver-xorg-video-dummy), because it has outputs no cable goes
# into, which is what a virtual display needs on X11 (ADR 0197). A mount
# namespace, because WSLg keeps /tmp/.X11-unix read-only and the app's X11
# client knows no other place to look for the server's socket.
set -euo pipefail
if [ "${1:-}" != --inside ]; then
  exec unshare -m bash "$0" --inside "$@"
fi
name=$2 display=$3
repo=$(cd "$(dirname "$0")/../.." && pwd)
home=/root/.lumepeer-wsl/$name
mkdir -p "$home/app" "$home/run"
chmod 700 "$home/run"
mount -t tmpfs -o mode=1777 tmpfs /tmp/.X11-unix

# A copy for each node: agent.py knows an app by the path of its executable.
cp -u "$repo"/target/e2e/linux/lumepeer-* "$home/app/"
chmod +x "$home"/app/lumepeer-*

cat >"$home/xorg.conf" <<'EOF'
Section "ServerFlags"
  Option "AutoAddDevices" "false"
EndSection
Section "Device"
  Identifier "dummy"
  Driver "dummy"
  VideoRam 512000
EndSection
Section "Monitor"
  Identifier "monitor"
  HorizSync 5.0-1000.0
  VertRefresh 5.0-200.0
EndSection
Section "Screen"
  Identifier "screen"
  Device "dummy"
  Monitor "monitor"
  DefaultDepth 24
  SubSection "Display"
    Depth 24
    Modes "1280x720"
    Virtual 8192 4096
  EndSubSection
EndSection
EOF

# Without a display of its own in its environment: agent.py looks through the
# processes for a session, and would take WSLg's from here.
env -u DISPLAY -u WAYLAND_DISPLAY Xorg ":$display" -config "$home/xorg.conf" -logfile "$home/xorg.log" -noreset -nolisten tcp \
  -novtswitch -sharevts >"$home/xorg.out" 2>&1 </dev/null &
server=$!
trap 'kill "$server" 2>/dev/null || true' EXIT
for _ in $(seq 1 50); do
  [ -S "/tmp/.X11-unix/X$display" ] && break
  kill -0 "$server" 2>/dev/null || { tail -5 "$home/xorg.out" "$home/xorg.log" >&2; exit 1; }
  sleep 0.1
done

# The agent's answers go out on a descriptor of their own: what the session bus
# starts writes to the same standard output, and that is not JSON.
exec 3>&1
env -u WAYLAND_DISPLAY -u PULSE_SERVER HOME="$home" DISPLAY=":$display" XDG_RUNTIME_DIR="$home/run" \
  XDG_SESSION_TYPE=x11 \
  dbus-run-session -- bash -c 'exec python3 -u "$0" >&3' "$repo/e2e/matrix/agent.py" >&2
