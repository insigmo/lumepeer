# Read in by the checks on an emulator: waits until its system has started.
#
# Android says that it has started, and then its interface puts the colours of the
# wallpaper over the resources of every application, up to a minute and a half
# later on GitHub's machines. Android creates every activity anew for that, and
# ours does not live through it: the scanner may stay shut and a session is gone
# (ADR 0208, a known defect). The interface itself has died in that time too.

# How often the resources have changed, and which process the interface is.
state_of() {
  adb -s "$1" shell 'dumpsys activity processes; echo "interface $(pidof com.android.systemui)"' |
    awk '/mGlobalConfiguration/ && match($0, / as\.[0-9]+/) { as = substr($0, RSTART + 4, RLENGTH - 4) }
      /^interface/ { print "resources " as ", interface " $2 + 0 }'
}

# settle <serial>, before its log is emptied.
settle() {
  local before='' now since="${SECONDS}" enough
  [ "$(adb -s "$1" shell getprop debug.lumepeer.settled | tr -d '\r')" != 1 ] || return 0
  for _ in $(seq 100); do
    now="$(state_of "$1")"
    if [ "${now}" != "${before}" ]; then
      echo "$1: ${now}"
      before="${now}"
      since="${SECONDS}"
    fi
    # The interface says when it is done with the colours, and the change comes
    # seconds after. A log that has lost the line has only time to go by.
    enough=90
    if adb -s "$1" logcat -d -s ThemeOverlayApplier | grep 'Executing onComplete' > /dev/null; then
      enough=20
    fi
    if [ $((SECONDS - since)) -ge "${enough}" ]; then
      echo "$1: at rest for ${enough} s"
      adb -s "$1" shell setprop debug.lumepeer.settled 1
      return 0
    fi
    sleep 2
  done
  echo "$1: goes on without having come to rest"
}
