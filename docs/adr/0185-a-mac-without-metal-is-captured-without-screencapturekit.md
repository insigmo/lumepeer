# ADR 0185 — A Mac without Metal is captured without ScreenCaptureKit

Status: accepted
Date: 2026-12-15

Replaces the decision of
[ADR 0181](0181-a-mac-without-metal-is-never-asked-for-nv12.md) (a Mac without
Metal is captured in BGRA, through `ScreenCaptureKit`).

## Report

Reported 2026-12-15 on the `macos_new` VM (macOS 26.7.2, no Metal device) with
v0.0.185, which carries ADR 0181: connecting still throws the Mac's user out to
the login window.

The log of 18:44:35, local time, shows ADR 0181 doing what it says, and the
window server dying anyway:

- one BGRA stream is asked for, no NV12 one before it, and it starts;
- `WindowServer`, 7 ms later: "Display stream 0x28933 filters windows",
  "Display stream 0x28933 is recomposited";
- 3 ms later: "transient surface ... not found" from two compositor contexts at
  once, `SIGABRT`, "Window Server exited, closing down the session
  immediately".

So the format was never the cause. Three more crashes of the same signature
that day, none of them from Lumepeer, narrow it down:

| What ran | Result |
|---|---|
| another program's plain BGRA `SCStream` | window server aborted |
| `SCScreenshotManager` in a loop (it opens a stream per shot) | aborted on the second shot |
| plain BGRA `SCStream` at the login window, as a control | aborted |

## Measured

At the login window of the same VM, where no session can be lost, with the
pointer moving all along. The control above ran under the same conditions.

| API | Result | Rate |
|---|---|---|
| `CGDisplayCreateImage` | survived 10 s | 12 pictures/s |
| `CGWindowListCreateImage` | survived 5 s | 10 pictures/s |
| `CGDisplayStream`, no cursor | survived 15 s and 15 restarts | 27 pictures/s |

`WindowServer` logged "is not recomposited" for every `CGDisplayStream`. It
hands over the picture already composited for the screen. An `SCStream` always
has a window filter, so its picture is composited a second time, beside the
screen's own, and that second pass is what the software compositor does not
survive.

It stayed so with a window on screen that forbids being captured. A
`CGDisplayStream` asked for half the display's size delivered only black.

## Decision

**A Mac with no Metal device opens no `SCStream`.**

1. The picture comes from a `CGDisplayStream`: BGRA, without the cursor (this
   backend draws it, ADR 0152), at exactly the display's own pixel size.
2. There is no desktop audio. It exists only as an `SCStream`, so
   `MacosAudioCapturer::start` refuses and the session stays video-only (§18).
3. `SCShareableContent` is still asked first. It opens no stream, and it is
   what reports a missing Screen Recording permission; the new path is not a
   way around it.

A Mac with Metal is captured exactly as before.

## Consequences

- The picture path of such a Mac rests on an API Apple deprecated in favour of
  the one that crashes there. It is still exported by macOS 26. Where it is
  gone, `CGDisplayStreamCreateWithDispatchQueue` is a missing symbol, so a new
  macOS major version has to be tried before it is called supported.
- On a HiDPI display without Metal the picture has the display's pixels rather
  than its points, unlike every other Mac. None has been seen.
- A Mac VM with an audio device loses the desktop sound it had on the macOS
  versions whose window server survived these streams.
- The capture test `the_screen_is_captured_and_captured_again` is ignored by
  default. On a Mac without Metal it belongs at the login window.
