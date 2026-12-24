# ADR 0198 — The virtual display on Windows is a signed driver we carry

Status: accepted
Date: 2026-12-22

Completes [ADR 0197](0197-a-host-can-be-given-a-virtual-display.md) on Windows. Builds on
[ADR 0043](0043-one-privileged-helper-with-one-capability.md) (the helper service) and
[ADR 0169](0169-the-host-is-a-system-process-in-the-session-and-the-client-runs-unelevated.md) (the host
runs as `LocalSystem` in the signed-in session).

## Context

Windows shows a monitor that exists only in software when an indirect display
driver says so. Windows loads a display driver only with Microsoft's own
signature. Getting one for a driver of ours takes an EV certificate and a
Partner Center account, and the owner chose a ready driver over buying them.

An installed Lumepeer must need nothing else on the computer, so whatever is
chosen ships inside it.

## Decision

**The driver is Amyuni's `usbmmidd_v2` 2.0.0.1, for x64.** 373 repositories and
49 driver catalogues were looked through. Two drivers carry Microsoft's
signature and may be redistributed; the other one offers no size of one's own.
The owner accepted on 2026-12-22 that the code of this one is closed.

- Its licence allows use "for any purpose" and redistribution. It asks for an
  acknowledgement in the documentation, which the README has, and for its
  notice, which the third-party notices in About carry.
- The licence also speaks of an advertisement page. The driver itself has no
  address of one and imports no network function.
- Only the three signed files are carried: the INF, the catalogue and the x64
  DLL, in `crates/media/drivers/usbmmidd_v2` and from there inside the
  executable. The package's own installer is not signed and is not used. A test
  compares the files with what was checked.

**The host installs it when it is first asked for a display.** Not the
installer: most computers will never have one, and a driver that is not there
cannot go wrong. It takes about a second. Lumepeer writes the files next to its
own executable, where only administrators can write, hands them to
`DiInstallDriver` and deletes them; Windows keeps its own copy.

**The device lives exactly as long as the host's process.** It is made with
`SwDeviceCreate` and has no life of its own. The usual way, a device registered
once with the class installer, is what gives other products of this driver a
second screen after every restart and after every crash. Here a killed host
takes its monitor with it, and there is nothing to clean up at the next start.

**A size is written before the monitor is plugged in.** The driver reads its
list of sizes at that moment only, so another size means taking the monitor out
and putting it back, about a third of a second. The capture lets go of it first
and waits, so nothing ends in between.

**The monitor is found by the device it hangs on**, not by a name or a number:
another program may have a monitor of the same driver. If Windows brings it
back switched off, or as a copy of another monitor, because it was last left
that way, it is made a screen of its own again.

**The driver's control interface is closed to everybody but the system and its
administrators.** The package opens it to every account of the computer.

**Uninstalling takes the driver away.** `lumepeer-service --uninstall` removes
the device and the package, but leaves the package if a device of another
program runs on it. An update removes it too, and the next request installs it
again.

**A guest of a computer without any monitor sees the display.** It is let in
when there is nothing to capture, and so was not counted as a viewer. When a
display becomes ready, every guest who may watch is counted again. This holds
for every platform.

## What was checked

On disposable GitHub machines, Windows Server 2022 and 2025, never on a computer
in use. `.github/workflows/virtual-display.yml` repeats this whenever the driver
or the capture code changes:

- installed, shown at 1368x912, resized to 1920x1080, 2560x1600 and 640x480,
  taken away and made again;
- captured by the ordinary Desktop Duplication path, with the viewer moved to it
  and back;
- gone after its process was killed;
- back switched on after it was left switched off;
- its control interface refused to an account that is no administrator;
- gone after `--uninstall`, package included.

The same tests were run once as `LocalSystem` in the signed-in session, which is
how an installed host runs.

On 2026-12-24, with the owner's consent, on a Windows 11 computer with an AMD
graphics card and a monitor of its own, watched from another computer over the
internet. The host was a test build run as an administrator:

- the driver installed and the display there 1.8 s after it was first asked for,
  about a second at every later request;
- 1368x912, 2560x1600, 3440x1440 and 1600x720, each seen by the guest 1.1 to
  1.5 s after it asked, once the guest's H.265 decoder followed a change of size
  ([ADR 0190](0190-h265-comes-back-through-the-hardware-both-ends-already-have.md));
- the guest's pointer within two pixels of its place on the new screen;
- the real monitor kept its place, size and scale;
- gone 0.3 s after the session ended, and 2 s after the host was killed.

Not checked:

- Windows 10; the same computer with the installed host, which runs as
  `LocalSystem`;
- a Windows without any monitor. With its only display adapter disabled, the
  test machine still showed a 1024x768 screen. Only the host's side of it is
  tested, with a desktop that stands in for the real one;
- a display that was left as a copy of another monitor. The test machine refused
  to make one.

## Consequences

- Windows on Arm says that the platform cannot: the package has no Arm driver.
- A host that runs without administrator rights, which is a development build,
  says the same.
- `lumepeer-cli display add` does not reach the host on an installed Windows.
  It asks the client, and there the service hosts the computer; the channel
  between them carries no such request. A guest can ask.
- The driver dates from 2021 and gets no updates. A Windows that stops loading
  it is a Windows that cannot make a virtual display; nothing else depends on
  it.
- The list of sizes is the driver's, not the device's: another program with the
  same driver finds our last size among its own.
- The scale of the new monitor is whatever Windows picks for it.
