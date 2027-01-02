# Platform support

What Lumepeer does on each system, as of 2026-12-23 (master `544709b`), and
after the tables the notes from particular hardware: Raspberry Pi, ChromeOS and
FreeBSD.

How to read the tables:

- **yes** — in the released build, and it has worked on a real machine or a
  virtual one;
- **unproven** — in the released build, with tests, but nobody has seen it work
  on such a machine;
- **no** — not there, or the system does not allow it. The application says so
  instead of failing silently.

A number in brackets is the ADR with the reasons and the details.

## Clients

| Client | Hosts (is controlled) | Guests (controls) | State |
|---|---|---|---|
| Windows 10 and 11, x64 | yes | yes | released |
| Windows on Arm | unproven | unproven | released, never run on such a computer |
| macOS on Intel | yes | yes | released; tried on a virtual machine without Metal |
| macOS on Apple silicon | unproven | unproven | released; CI builds and tests it, no session has been held on one |
| Linux x86-64 (deb, rpm, AppImage) | yes | yes | released |
| Linux Arm64, Raspberry Pi included | see [Raspberry Pi](#raspberry-pi-45-arm64-raspberry-pi-os-64-bit) | unproven | released |
| Web browser | never | unproven | published (0203); tried in Chrome and Firefox against a test host, not against a real one |
| Android 10 and later, arm64 | yes, [to look at or to use](#an-android-phone-that-can-be-used-from-a-computer); typing before Android 13 tried on an emulator only ([0212](adr/0212-a-phone-is-a-host.md)) | yes | an APK in every release (0202); tried on a Pixel 9 Pro XL with Android 17 |
| iPhone and iPad | never | through Safari (0203), unproven | the application builds and is tried in a simulator (0204); installing it needs an Apple Developer Program account |
| FreeBSD | no | no | [ADR 0068](adr/0068-freebsd-is-not-a-supported-platform.md) |

iPhones, iPads and browsers are guests only. An iPhone could show its screen, to
look at, from iOS 27 on: [ADR 0213](adr/0213-an-iphone-can-show-its-screen-from-ios-27.md), on hold.

### An Android phone that can be used from a computer

`Lumepeer_…_arm64.apk` connects to others and shows the phone's screen to look at.
To let a guest touch the phone and type on it, install
`Lumepeer_…_arm64_control.apk` over it. Google Play Protect refuses that file when
it is opened on the phone, because it holds an accessibility service
([0212](adr/0212-a-phone-is-a-host.md)), so it goes there from a computer:

1. On the phone, switch on developer options and in them "USB debugging".
2. Connect the phone with a cable and run
   `adb install -r Lumepeer_…_arm64_control.apk`.
3. In Lumepeer press "Show this phone" and follow what it says about the
   accessibility settings. If Android calls the setting restricted, open the
   application's page, tap ⋮ and choose "Allow restricted settings".

## What a host can do

| | Windows | macOS with Metal | macOS without Metal (a VM) | Linux, X11 | Linux, Wayland |
|---|---|---|---|---|---|
| Picture of the screen | yes | unproven | yes (0185) | yes | yes, where the desktop's portal can share the screen; otherwise it says so (0166) |
| Asks at the screen first | no | once, Screen Recording and Accessibility | the same | no | once, then the portal remembers (0160) |
| Mouse and keyboard | yes | unproven | yes | yes | yes |
| Sound of the computer | yes (0137, 0147) | unproven (0156) | no (0185) | yes | yes |
| Hardware H.264 | yes, Media Foundation | unproven, VideoToolbox (0066) | no | VA-API (0040) | VA-API, zero-copy where the portal gives DMA-BUF (0088, 0161) |
| Hardware H.265 | yes (0190) | unproven, Apple silicon (0199) | no | no (0199) | no (0199) |
| AV1 | yes, in software where there is no hardware encoder (0141) | in software | in software | in software | in software |
| Virtual display (0197, 0198) | x64 only; proven on Windows Server, not on Windows 10 or 11 | unproven, a private interface of macOS | no | only with an unused `VIRTUAL*` or `DUMMY*` output; proven on Xorg with `dummy` | proven on GNOME 48, in a session without a monitor; unproven on KDE Plasma 6; no on Sway, Hyprland, Cinnamon |
| Sign-in screen, before anybody logs in | yes (0126, 0169) | unproven (0151) | unproven (0151) | unproven (0151) | unproven (0151) |
| UAC prompt and lock screen in the picture | yes (0056, 0133) | — | — | — | — |
| Terminal, files, tunnels, chat | yes | unproven | yes | yes | yes |

## What every desktop client has

| | Note |
|---|---|
| Invite as a code, a link and a QR code (0192) | The https form of the link opens a page on GitHub Pages (published since 2026-12-24); the `lumepeer://` form needs no page |
| Waking a saved computer, by itself or through another one on its network (0193) | The packet has been seen to arrive. No sleeping computer has been woken with it yet |
| "LAN and VPN only" (0195) | CI checks that no outside address and no DNS name is contacted |
| `lumepeer-cli` and [SKILL.md](../SKILL.md) (0194) | Not tried on macOS |
| Touch gestures and the data-saver preset (0196) | Tried with emulated touches, not on a touch screen |
| Interface in 13 languages | One of them right to left |

## Raspberry Pi and ChromeOS: the notes

Written for gap-tasks/05 (`docs/gap-tasks/05-packaging-arm-chromeos-freebsd.md`,
backlog item 10). FreeBSD is covered separately in
[ADR 0068](adr/0068-freebsd-is-not-a-supported-platform.md) — that is a
research-only call with no hardware behind it, kept out of this file because
this file is otherwise all real, on-device verification.

Read this section by what was actually run versus researched:

- **Raspberry Pi** — real hardware, `ssh beta@pi.local`, a Raspberry Pi 4
  Model B Rev 1.4. Everything under it was executed on that device unless
  marked otherwise.
- **ChromeOS/Crostini** — no Chromebook was available to this session.
  Everything under it is drawn from Google/Chromium's own published
  architecture docs, clearly cited, and is **not verified on a device**. Do
  not read anything there as tested.

## Raspberry Pi 4/5 (arm64, Raspberry Pi OS 64-bit)

### Device and what was on it

`ssh beta@pi.local` reached a real Raspberry Pi 4 Model B Rev 1.4, 7.6 GiB
RAM, 4 cores, running **Raspberry Pi OS "trixie" (Debian 13) — the Lite
(headless) image**: `Linux pi 6.12.47+rpt-rpi-v8 #1 SMP PREEMPT Debian
1:6.12.47-1+rpt1`, glibc 2.41. No display was attached (`/dev/fb*` absent,
both DRM connectors report `status: disconnected`), and no desktop session
was installed at all — no `xserver-xorg`, no display manager, no wlroots
compositor, nothing under `dpkg -l` beyond X11/Wayland *client* libraries
(`libx11-6`, `libwayland-client0`) and the portal backends
(`xdg-desktop-portal`, `xdg-desktop-portal-gtk`, `xdg-desktop-portal-wlr`).
`XDG_SESSION_TYPE=tty`, `loginctl list-sessions` showed only the SSH login,
no seat. Everything needed to actually exercise a graphical session — Xvfb,
`sway`, `seatd`, `gnome-keyring`, `xterm` — was installed during this
session and is recorded below as installed, not assumed present on a stock
image.

### Installing the package

The workspace's own release pipeline (`.github/workflows/release.yml`)
already publishes a `linux-arm64 (deb/rpm)` row built on `ubuntu-24.04-arm`
with `capture-x11,capture-portal,encode-vaapi-zero-copy,encode-aom`. Rather than cross-compile
locally under this session's own disk constraints, the **prebuilt release
artifact** was used: `Lumepeer_0.0.62_arm64.deb` from
[release v0.0.62](https://github.com/insigmo/lumepeer/releases/tag/v0.0.62),
downloaded directly onto the Pi with `curl`. That release was built from
commit `b879491`, which is the direct parent of this batch's base commit
`8200dd0` — the one commit between them (`8200dd0`) is docs-only
("docs: add gap backlog and second-wave gap-tasks batches"), so the binary
is functionally identical to what this branch would produce.

```
Package: lumepeer
Version: 0.0.62
Architecture: arm64
Depends: libpipewire-0.3-0, libwebkit2gtk-4.1-0, libgtk-3-0
Recommends: xdg-desktop-portal, pipewire
```

`sudo apt-get install -y ./Lumepeer_0.0.62_arm64.deb` resolved cleanly with
**zero missing dependencies** and no extra downloads (0 B/14.6 MB — nothing
new to fetch). That is worth calling out precisely because Raspberry Pi OS
trixie has renamed the underlying libraries for the 64-bit `time_t`
transition (`libpipewire-0.3-0t64`, `libgtk-3-0t64` are what `apt-cache
policy` actually finds; the un-suffixed names the `.deb` depends on resolve
via each package's transitional `Provides`). `apt` handled this
transparently; a raw `dpkg -i` without `apt`'s dependency resolution would
not have.

### glibc floor (ADR 0017)

ADR 0017 declares a floor of glibc 2.35 and patches away weak `GLIBC_2.39`
requirements at bundle time. On the installed binary:

```
$ objdump -T /usr/bin/lumepeer-desktop | grep -oE 'GLIBC_[0-9.]+' | sort -Vu | tail -5
GLIBC_2.29
GLIBC_2.30
GLIBC_2.32
GLIBC_2.33
GLIBC_2.34
```

Highest requirement is 2.34 — inside the 2.35 floor, and comfortably below
the Pi's own 2.41. No patched-weak `GLIBC_2.39` symbol shows up either,
consistent with `ci/glibc-floor.mjs` having done its job on the
`ubuntu-24.04-arm` build host. This is a real check against a real binary,
not a re-read of the ADR.

### Runtime dependency versions actually present

| Dependency | Declared | Installed on this Pi |
|---|---|---|
| `libpipewire-0.3-0` | Depends | `libpipewire-0.3-0t64` 1.4.2-1+rpt2 (satisfies via `Provides`) |
| `libwebkit2gtk-4.1-0` | Depends | 2.50.4-1~deb13u1 |
| `libgtk-3-0` | Depends | `libgtk-3-0t64` 1:3.24.49-3+rpt8 (satisfies via `Provides`) |
| `xdg-desktop-portal` | Recommends | 1.20.3+ds-1 |
| `pipewire` | Recommends | 1.4.2-1+rpt2, with `wireplumber` 0.5.8-2 and `pipewire-pulse` |

All ADR 0039-listed runtime deps are present on stock Raspberry Pi OS
trixie, Lite image included — this was not something the Lite image
guaranteed by design, it happens to already carry these because trixie's
own base install pulls in PipeWire-adjacent packages for other reasons.

### A real, undeclared requirement this device exposed: the Linux Secret Service

The Pi is where this surfaced, but it is not Pi-specific — it is true of
**any** Debian/Raspberry-Pi-OS-Lite-shaped install, including a headless
server or a container. It belongs in this doc because "install the .deb and
run it" is exactly the step that hit it.

The transport's `keystore::open()` (`knocknock`, ADR 0221) deliberately refuses
to fall back to
an encrypted file on Linux — the doc comment is explicit that doing so
"would weaken the storage of §11.2 without the user being told." On Linux
that means the D-Bus Secret Service (`org.freedesktop.secrets`,
conventionally served by `gnome-keyring` or a distro's equivalent) is a hard
requirement to bind the network endpoint at all, host or guest role, view
window or none. Neither the `.deb`'s `Depends` nor its `Recommends` mention
one, and Raspberry Pi OS Lite ships none.

Running `lumepeer-desktop` on a fresh Lite install (real D-Bus session bus
at `/run/user/1000/bus`, real Xvfb display, no keyring installed) shows a
GTK window appear — capture/GTK init happens first and does not need the
keystore — then a few seconds later the process exits:

```
fatal: failed to bind the network endpoint: keystore unavailable: zbus error:
org.freedesktop.DBus.Error.ServiceUnknown: The name org.freedesktop.secrets
was not provided by any .service files
```

Installing `gnome-keyring` (`sudo apt-get install -y gnome-keyring`,
available in trixie's own repos, 48.0-1) is not sufficient by itself either.
`gnome-keyring-daemon`'s documented `--unlock` behavior ("read a password
from stdin ... or create it if the login keyring does not exist") did not
create a usable default collection in this session over SSH — `secret-tool
store`/`lookup` and a direct D-Bus `ReadAlias("default")` both kept
returning no collection. Creating one explicitly via
`Service.CreateCollection` does start a `Prompt`, but completing that prompt
requires an interactive confirmation dialog (`gcr-prompter`) that never
rendered a window in this headless setup and the prompt auto-completed as
dismissed. This is the standard PAM (`pam_gnome_keyring`) integration path
that a real graphical login unlocks automatically with the user's login
password — not reproducible non-interactively over SSH in the time this
session had, and Raspberry Pi OS Lite has no such login flow to begin with
(it has no display manager).

**Net finding:** a stock Raspberry Pi OS Lite install cannot run
`lumepeer-desktop` at all — not degraded, not view-only, an unconditional
fatal exit — until a Secret Service provider is installed *and* its default
collection is unlocked, and the latter is not straightforward without a
graphical login session. This is a real gap between what the `.deb`
declares and what it actually needs, independent of ARM/aarch64 specifics;
it would reproduce identically on an amd64 Debian server install. Fixing it
(declaring a `gnome-keyring` dependency, or a documented headless-unlock
recipe, or a different keystore fallback policy for genuinely headless
targets) is a `crates/net` design question outside this packaging batch's
authorized files (this batch's task list is `docs/` and, conditionally, the
release matrix) and is called out here as a finding, not fixed here.

### Host role: what could and could not be exercised

No desktop session (X11 or Wayland) exists on Raspberry Pi OS Lite by
default. Both were stood up manually for this test, and both are reported
honestly for what they reached given the keystore gate above:

**X11.** `Xvfb :99 -screen 0 1920x1080x24` gives a real (virtual) X server;
`xrandr` reports one 1920x1080 monitor. `DISPLAY=:99
/usr/bin/lumepeer-desktop`, run with a genuinely unlocked keystore path
would be needed to reach a live capture session — this session could not
get a keyring unlocked (see above), so the **X11 capture/encode path itself**
was verified independently, directly through `lumepeer-media`
(`capture-x11,encode-aom` features), not through the full desktop app —
see "Software `openh264` numbers" below. This is a real, on-hardware
measurement of the same `X11Capturer`/`select_encoder` code path the app
uses; it is just not wrapped in the app's own network/session layer.

**Wayland.** A real wlroots compositor (`sway` 1.10.1, `libwlroots-0.18`
0.18.2) was brought up via `seatd` (installed and started; the Pi's `beta`
user is already in the `video` group `seatd -g video` grants access to) —
`sway`'s own Wayland socket (`wayland-1`) came up, `swaybar`/`swaybg`
attached to it. That is a real, working Wayland session. The
`xdg-desktop-portal-wlr` screen-cast backend, however, failed immediately
with `Could not find render node` when `sway` ran under
`WLR_BACKEND=headless` (needed because no monitor is attached), and reverting
to `sway`'s normal DRM auto-detection found zero connected outputs
(`swaymsg -t get_outputs` → `[]`) since there is genuinely no display
plugged into this Pi's HDMI port. **The ADR 0039 portal capture path was not
exercised end to end on this device.** What was verified: the compositor
and both portal daemons (`xdg-desktop-portal`, `xdg-desktop-portal-gtk`,
`xdg-desktop-portal-wlr`) install and start cleanly on this OS/kernel
combination; what stalled is DMA-BUF export from a compositor with no real
GPU-backed output, which needs either a physical monitor on the Pi's HDMI
port or a software-rendering configuration this session did not find a
working combination for in the time available.

### Guest role

Not reached as a full session for the same keystore reason as the host role
above. The window/GTK/webview stack initializes normally under Xvfb (a
window titled `lumepeer-desktop` was observed via `xwininfo` before the
delayed keystore panic), so nothing here suggests a guest-side rendering
problem specific to arm64 — the blocker is the same Secret Service gate,
not the guest UI.

### Host+guest pairing

The task's own rule (two Lumepeer processes cannot share one desktop) calls
for a second machine. `192.168.40.128` (`LINUX_HOST` in `Taskfile.yml`) and
`192.168.40.130` (`WAYLANDLINUX_HOST`) were both unreachable — `ssh: connect
... Connection timed out` — on repeated attempts over the course of this
session; `betas-iMac.local` failed mDNS resolution outright. The main
Windows desktop this session runs on was deliberately not used as the
second machine, per this batch's own instructions. **No live host+guest
pairing test was completed on real hardware in this session** — see the
"could not verify" list at the end of the parent report for what exactly
was missing.

### Software `openh264` numbers on Pi 4

Because the full app could not get past the keystore gate, real numbers for
the capture→encode path were measured directly against
`lumepeer-media`'s own public API (`X11Capturer` + `select_encoder`,
`capture-x11,encode-aom` features), built **natively on the Pi**
(`rustup` stable 1.98.1/aarch64, `cmake`/`build-essential` installed for
`openh264-sys2`'s vendored C++ build, which compiled with
`HAVE_NEON_AARCH64` — the real NEON-optimized path, not a generic fallback).
This exercises the identical `ScreenCapturer`/`VideoEncoder` code the
desktop app calls; it is just not wrapped in the app's network/session
layer, which is exactly the part the keystore gate blocked.

Test content: an `xterm` window (604x524) on the `Xvfb :99` 1920x1080
desktop, continuously scrolling one line of text every 50 ms — a real,
modest, "someone is working in a terminal" workload, not a synthetic
worst-case full-screen flash and not an idle desktop either (an idle screen
would mostly report `next_frame() -> None`, since capture only returns a
frame when the hash changes, and would say nothing about encode cost).

Encoder config used: the workspace defaults (`EncoderConfig::default()`) —
30 fps target, 8000 kbps target bitrate, H.264, exactly what a fresh session
starts at before ABR adjusts it.

**The numbers were never written down**, so there is no recommended profile for
a Pi. A new measurement has to start over: `openh264` has since left the
product, and libaom is its one software encoder
([ADR 0162](adr/0162-libaom-is-the-one-software-codec-and-a-host-follows-its-guests-screen.md)).

### What is explicitly refused

- **32-bit Raspberry Pi OS (armv7).** Not supported. No new release-matrix
  row is added for it; this is the explicit record of that refusal the
  batch asks for.
- **The Raspberry Pi hardware encoder (V4L2 M2M).** Out of scope for this
  batch by the batch's own instruction — a different backend, a different
  pass.
- **ABR constants.** Not touched. They are shared across every platform by
  design; a Pi-specific tuning pass would violate that.

## ChromeOS (Crostini) — researched, not verified on hardware

No Chromebook was available to this session. Nothing below was run; all of
it is drawn from Google/Chromium's own published documentation, cited
inline. Read every claim in this section as "this is what Crostini's own
architecture says should happen," not as "this was observed."

### What Crostini actually is

A Linux (Termina VM, Debian container) environment ChromeOS runs
alongside itself, not inside it. Chromium's own container/VM documentation
is explicit about the isolation model:
["by design, one client cannot get access to any other client on the
system"](https://chromium.googlesource.com/chromiumos/docs/+/master/containers_and_vms.md) —
stated as a deliberate security boundary, not an incidental gap. Graphical
output goes through **Sommelier**, "a Wayland proxy compositor that runs
inside the container," which forwards "contents, input events, clipboard
data" between container apps and Chrome, and starts **Xwayland** (rootless)
for X11 clients, acting as their window manager.

### Host role: expected impossible, and this is why

A Wayland client — which is what `lumepeer-desktop` is via `wry`/GTK on
Linux, X11 or portal path either way — only ever gets the one Wayland
surface Sommelier hands it. There is no protocol path from inside the
container to "the whole ChromeOS desktop," and Chromium's own text above
says that gap is deliberate, not a missing feature: a compromised or
malicious container app is specifically meant to be unable to see or attack
anything outside its own window. Neither `capture-x11` (would only ever see
Xwayland's own rootless composited surface, not the ChromeOS desktop behind
it) nor `capture-portal` (the portal negotiates a *stream Sommelier itself
would have to offer*, and nothing in Sommelier's documented feature set
offers "the ChromeOS compositor's own screen") has a route to real host-role
capture here. **Expected: host role does not work, by the platform's own
design, not by a Lumepeer limitation that could be coded around.**

The task file asks that this be closed in the UI with an honest message
(§18) rather than a blank screen. `MediaUnavailable` /
`MediaUnavailableReason::{NoCaptureBackend,NoEncoder}` (ADR 0024) already
exists for exactly this shape of problem — a host that cannot produce a
picture says so on both screens instead of leaving the guest waiting. It is
**not a clean fit for Crostini specifically**, though: ADR 0024's mechanism
fires when the capture backend fails to *start* (no display, no portal
grant). On Crostini, `capture-x11`/`capture-portal` would very plausibly
*start successfully* against Xwayland's own rootless surface and report a
picture — just the wrong one, the container's own composited output rather
than the ChromeOS desktop the operator thinks they are sharing. Recognizing
that specific case (running inside a Crostini container at all, versus a
real Linux desktop) is new detection work, not a rewire of an existing
switch, and this batch's file list for Task 2 was `docs/` only.

**That follow-up is now done in code, and still not run on a device.**
`lumepeer_media::capture::inside_chromeos_container()` looks for
`/dev/.cros_milestone` — not a heuristic: `tremplin`, the daemon that
creates Crostini containers, bind-mounts that file into every container it
starts from its VM's `/run/cros_milestone`
([tremplin `main.go`](https://chromium.googlesource.com/chromiumos/platform/tremplin/+/42d020e1b9c64d146390c97b14e415600473fd84/src/chromiumos/tremplin/main.go)).
When it is there, `platform_backend()` refuses before any backend is tried,
with the same `CaptureUnavailable` a build without a capture backend gives —
so the host never sends Xwayland's rootless root window as if it were the
screen, a connecting guest is told `NoCaptureBackend` (ADR 0024), and the
host's own window says why in words a person can act on: this Linux runs
inside ChromeOS and cannot see its screen, and connecting *to* other devices
from here works as usual. The guest role is untouched. Whether the marker is
present on a current ChromeOS release, and what the window looks like there,
is exactly what a Chromebook would still have to confirm.

### Guest role: expected to work, unverified

Nothing in Sommelier's documented model prevents an ordinary windowed Linux
GUI app from running as a normal client — this is exactly the case Crostini
is built for (running Linux desktop apps in a window). The guest role only
ever needs its own window, normal input events landing on it, and clipboard
text — all three are explicitly listed as things Sommelier forwards.
**Expected: works**, in the same sense every other GTK/Wayland Linux app
works under Crostini. Not run on a device.

### Audio: genuinely open

ChromeOS has bridged Crostini audio to its own CRAS server via PulseAudio
since ChromeOS 74 (playback) and 79 (capture) — well documented. Lumepeer's
Linux audio backend (ADR 0039) is **PipeWire**, not PulseAudio, talking
directly to a PipeWire graph (`STREAM_CAPTURE_SINK` on the monitor of the
default sink). Whether a Crostini container's guest tools expose a native
PipeWire graph backed by that CRAS bridge, or only a PulseAudio-compatible
socket, was not something this session could pin down to a primary source
with confidence — general reporting on `cros-container-guest-tools`
mentions PipeWire packaging work for the container side, but not
specifically whether it presents as a real PipeWire server Lumepeer's
`audio-capture-pipewire`/`playout::linux_pipewire` code would find and
attach to. **This is left as an open question, not a guess either way.**

### Input: expected to work, unverified

Ordinary keyboard/pointer events reaching a container's own window are the
core, oldest-supported Crostini use case; nothing found suggests a
restriction here beyond what Sommelier's normal forwarding already covers.
Not run on a device.

## FreeBSD

See [ADR 0068](adr/0068-freebsd-is-not-a-supported-platform.md) — decision:
not a supported platform, with the reasoning (upstream Tauri/wry has no
committed FreeBSD support, and the `webkit2gtk-4.1` port has a recent,
real, unresolved build failure in FreeBSD's own package infrastructure)
recorded there in full. No hardware was available to attempt a build either
way.

## The tray indicator library, and what each packaging format calls it

The Linux tray is `tray-icon` over `libappindicator-sys`, which loads
`libayatana-appindicator3` by `dlopen` at the moment the icon is built. It is
a hard runtime requirement of every Linux build — without it there is no tray,
and before
[docs/bugs/19-startup-autostart-and-linux-tray.md](bugs/19-startup-autostart-and-linux-tray.md)
there was no application either, because the failure to load is a panic inside
that crate rather than an error anything could degrade on.

The two packaging formats spell the package differently, which is why
`tauri.conf.json` lists a different name under `deb.depends` and
`rpm.depends`:

| Format | Package | Checked against |
| --- | --- | --- |
| `.deb` (Debian/Ubuntu) | `libayatana-appindicator3-1` | Debian 13 trixie, `0.5.94-1`, installed on the WSL Debian build box |
| `.rpm` (Fedora) | `libayatana-appindicator-gtk3` | `mdapi.fedoraproject.org` rawhide, `0.6.0-1.fc46`; it is also what `packages.fedoraproject.org` lists as the provider of `libayatana-appindicator3.so.1` |

Fedora is the RPM distribution these names target, the same assumption the
pre-existing `rpm.depends` entry `pipewire-libs` already makes (openSUSE would
call that one `libpipewire-0_3-0`). The `.rpm` is built on Ubuntu by the
release workflow's `rpm` tool, so nothing in CI resolves these names — they
are only checked when somebody installs the package.

A machine that has the package removed anyway is no longer a machine on which
the app fails to start: it logs an error naming both package names, runs
without a tray, and closing its window quits it rather than hiding it
somewhere with no icon to click.
