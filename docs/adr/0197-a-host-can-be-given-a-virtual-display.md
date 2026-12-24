# ADR 0197 — A host can be given a virtual display

Status: accepted
Date: 2026-12-22

Builds on [ADR 0048](0048-a-fifth-independent-grant-for-the-hosts-own-screen.md) (a guest may change the host's
own monitor, under a grant of its own), [ADR 0028](0028-remote-sas-and-view-toolbar.md)
(the list of monitors), [ADR 0160](0160-a-wayland-host-remembers-its-screen-grant.md) (the
portal remembers its answer), [ADR 0185](0185-a-mac-without-metal-is-captured-without-screencapturekit.md)
(what a Mac without Metal survives) and
[ADR 0194](0194-a-command-line-that-asks-the-running-application.md) (the
command line).

## Context

A server, a Mac mini or a laptop with its lid shut has no monitor. Its desktop
is then absent, or stuck at a size nobody chose. And a guest who looks at an
ordinary host through a window of another shape gets a scaled picture, unless it
changes the resolution of a monitor somebody may be sitting at.

Desktops can make a monitor that exists only in software. How is different on
every platform, and some cannot.

## Decision

**A host has at most one virtual display, and it is somebody's.** It belongs to
the guest that asked for it, or to the computer itself when the command line
asked. A guest's display goes when the guest leaves, when the session is
revoked and when the grant is withdrawn, like a changed resolution does. The
computer's own stays until `lumepeer-cli display remove` or until the
application closes. Another guest is told that it is in use.

**It is a grant of its own**, `virtual_display`, carried by full control and by
no lesser role, named in the consent dialog and checked again at every request.
A guest with the `display_mode` grant changes a screen a person looks at; this
one adds a screen nobody looks at, so neither includes the other.

**The protocol** (minor 27) has three messages:

- `VirtualDisplayRequest { width, height, scale_percent, refresh_hz }`, guest to
  host. Asked again, it changes the size. Every number is bounded before it
  reaches a display driver: 480 pixels to a side at least, no more pixels than a
  picture may have, 100 to 400 percent, 1 to 240 Hz.
- `VirtualDisplayRemove`, guest to host.
- `VirtualDisplayStatus`, host to guest: offered, starting, ready with the
  monitor's id and its real size, or unavailable with one of four reasons (not
  granted, the platform cannot, in use, refused).

The status goes out with the grant and whenever it moves, so a guest knows
before it asks. A display that is ready is preceded by a new `MonitorsList`.
Both sides send these only to a peer at minor 27.

**The host shows the display by itself** once it is there, and goes back to the
monitor it showed before when it goes, unless a guest has picked another one in
the meantime. Making one may take as long as a person needs for a dialog, so the
host looks every 250 ms for up to two minutes and does not hold anything up.

**The guest fits it to its window.** "Fit the host's screen to this window" in
the toolbar's settings asks for the window's own device pixels and scale, and
asks again one second after the window stopped changing size. While it is on
there is no host resolution to pick. After a reconnect the guest asks again,
unless the host had said no. A display is made in cells of eight pixels, so up
to seven pixels of the window stay empty; such a picture is drawn pixel for
pixel and not stretched over them.

**The command line** has `display add --width --height [--hidpi]` and
`display remove`. They go to the process that hosts the computer.

### Platforms

| Host | How | State |
|---|---|---|
| X11 with an unused output named `VIRTUAL*` or `DUMMY*` (the `dummy` driver, `intel` with `VirtualHeads`, some virtual machines) | RandR: a mode of our own on that output, beside the other monitors | Works. Checked live on Xorg with the `dummy` driver: made, resized, captured, removed, the screen back to its size |
| X11 without such an output (most desktops, Xvnc) | none | Says that the platform cannot |
| X11 under Mutter or KWin | as above | Not checked. These manage outputs themselves and may switch the new one off or move it |
| GNOME on Wayland | the portal's `VIRTUAL` source, a second session beside the running one | Works. Checked live on 2026-12-24 on Debian 13 (GNOME 48.7, xdg-desktop-portal-gnome 48.0) in a GNOME session without a monitor: made at 1368x912, made 1600x720, shown to a guest on another machine, given back. The portal says whether it has this source, and the person at the screen agrees once |
| KDE Plasma 6 on Wayland | the same | Not checked on a real desktop. A KWin 6.3.5 without a graphics card, on Debian 13, offered monitors and windows but no `VIRTUAL` source; a session with a graphics card may differ. KWin is known to make this source in a size of its own choosing; the guest is told the real one |
| Sway, Hyprland, Cinnamon and other desktops whose portal has no remote desktop with that source | none | Says that the platform cannot |
| macOS with Metal | `CGVirtualDisplay`; from 150 percent up at two pixels per point | Not checked on a real Mac. Compiled and linted only |
| macOS without Metal (a virtual machine) | none | Says that the platform cannot |
| Windows, x64 | a signed display driver that ships with the application ([ADR 0198](0198-the-virtual-display-on-windows-is-a-signed-driver-we-carry.md)) | Works. Checked live on Windows Server 2022 and 2025 |
| Windows on Arm | none | Says that the platform cannot |

**X11.** `xrandr --setmonitor` was in the plan and is not used: it only names a
part of a screen that is already there, so the desktop does not grow. A display
needs an output the driver can light with nothing attached, and there are few of
those. The X server keeps what it was told when a process dies, so the next
display made clears what an earlier process left.

**Wayland.** The display is a stream, and exists while somebody watches it.
There is none before a guest connects, and `display add` without a guest is
refused there. The desktop makes it as large as the stream asks. Its frames come
through shared memory only: sizes cannot be negotiated freely together with
DMA-BUF. Its grant is remembered in a file beside the ordinary one, because a
portal token stands for the whole answer, screen included.

**macOS.** `CGVirtualDisplay` is private. Every class and every method is looked
up at run time and its absence is an ordinary "cannot", so a macOS that drops it
breaks nothing else. A Mac without Metal is refused outright: other ways of
making the window server draw have ended the session of the person logged in
there (ADR 0150, ADR 0185), and nobody has tried this one.

## Consequences

- A host without a monitor can give a picture of a chosen size where its
  desktop supports one, and says that it cannot where it does not.
- Full control now also lets a guest add a screen. The consent dialog says so.
- Windows can move onto the new screen and are moved back by the desktop when it
  goes. A short loss of the connection does this too.
- When the application is killed on X11, the screen stays until the next one is
  made or the X server ends. Quitting takes it away. On Windows it goes with the
  process either way.
- The rate asked for is 60 Hz.
