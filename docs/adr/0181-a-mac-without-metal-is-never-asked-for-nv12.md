# ADR 0181 — A Mac without Metal is never asked for NV12

Status: superseded by [ADR 0185](0185-a-mac-without-metal-is-captured-without-screencapturekit.md)
Date: 2026-12-08

Amends [ADR 0157](0157-a-host-without-a-gpu-keeps-its-picture-sharp.md) (decision 5:
the Mac captures NV12 and falls back to BGRA) and continues
[ADR 0150](0150-the-mac-cursor-leaves-the-picture.md) and ADR 0152 (cited in
`capture/macos.rs`; it has no file): a software window server aborts on stream
changes a Metal one accepts.

## Report

Reported 2026-12-08 on the `macos_new` VM (macOS 26.7.2, v0.0.182): every
connection to the Mac throws its user out to the password screen.

It is not a lock. `WindowServer` aborts and `loginwindow` logs the user out
("Window Server exited, closing down the session immediately",
`directLogoutReason: WindowServerExited`), so every app dies, Lumepeer included.
The crash report has the same stack ADR 0150/0152 recorded: an assertion in
`CA::OGL::Context::push_surface` under `CompositorSW`, the software compositor
of a Mac with no Metal device (`MTLCreateSystemDefaultDevice()` answers nil on
this VM).

The unified log of the crash, local time:

- 09:56:46.90 — the host starts its picture stream in NV12. `WindowServer`:
  "The software renderer does not support 10-bit or YUV DisplayStream output",
  then `Start stream failed` (1003).
- 09:56:47.08 — ADR 0157's fallback starts the same display's stream again in
  BGRA, 170 ms later. `WindowServer`: "Dead sharing context", a new sharing
  context, `WSDisplayStreamGetDisplay: display = NULL`.
- 09:56:47.23 — "transient surface not found", `WindowServer` exits, the user
  is logged out.

Lumepeer's own log says "ScreenCaptureKit refused to enumerate capturable
content; grant Screen Recording": that line is written 120 ms after the window
server died, and is its consequence. `replayd` answered "TCC Allow" for both
streams.

`NV12_REFUSED` was meant to make the refusal a one-time cost, but it lives in
the process the crash kills. The restarted app asks for NV12 again on the
next connection, so every first connection after each login crashed. Before
ADR 0157 (v0.0.148 and earlier) the Mac asked for BGRA only, and sessions to
this VM held.

## Decision

**A Mac with no Metal device is never asked for NV12.** `has_metal` calls
`MTLCreateSystemDefaultDevice` once per process; without a device the picture
stream is BGRA from the first start, as it was before ADR 0157. A Mac with
Metal keeps NV12 first and `NV12_REFUSED` as its fallback.

The probe is the condition rather than the symptom: a window server without
Metal is the one that composites in software, the one that refuses YUV
streams, and the one whose aborts ADR 0150 and 0152 recorded. Waiting for the
refusal to detect it means starting the stream sequence that kills it.

## Consequences

- Connecting to a Mac without Metal (a VM) no longer logs its user out. The
  picture is BGRA converted to NV12 on the host's cores, as ADR 0157 measured
  for this VM once the refusal had been seen.
- `lumepeer-media` links `Metal.framework` on macOS. It is part of every
  macOS release Lumepeer supports; nothing is installed.
- The fallback from a refused NV12 stream to BGRA still exists for a Mac that
  has Metal and refuses anyway. Whether a BGRA start right after such a refusal
  is safe on a Metal window server is unmeasured; none has been seen to refuse.
