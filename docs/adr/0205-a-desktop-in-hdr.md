# ADR 0205 — A desktop in HDR

Status: accepted (the SDR half is built, the HDR half is decided and not built)
Date: 2026-12-24

Plan batch 16. Builds on [ADR 0012](0012-windows-screen-capture.md),
[ADR 0073](0073-a-captured-frame-can-stay-on-the-gpu-on-windows.md) and
[ADR 0190](0190-h265-comes-back-through-the-hardware-both-ends-already-have.md).

## Context

The batch starts with measurements, because two things were unknown: what our
capture makes of a desktop in HDR, and whether a page in WebView2 can show HDR
at all. `tools/hdr-spike` answers both by drawing fields of known brightness
and reading the composed desktop back. Measured on one machine: Windows 11,
WebView2 158, a laptop's built-in 4K HDR panel on Intel UHD graphics.

### The host: the present capture is wrong, for everybody with HDR on

| On the desktop | `DuplicateOutput` | `DuplicateOutput1`, FP16 |
|---|---|---|
| grey 128, white at 80 nits | 128 | 17 nits, right |
| grey 128, white at 200 nits | **194** | 43 nits, right |
| grey 188, white at 200 nits | **255** | 101 nits, right |
| fields of 100 to 1000 nits | all 255 | each to the nit |

The old call takes 80 nits for white whatever the brightness slider says. The
slider is at 80 only at its lowest, so a guest of a host with HDR on has been
getting a washed-out picture.

`DuplicateOutput1` is refused with `DXGI_ERROR_UNSUPPORTED` to a thread that is
not per-monitor DPI aware, which its page does not mention. Setting the thread's
awareness for the length of the call is enough.

### The guest: a `<video>` fed with decoded frames shows HDR, a canvas does not

WebView2 decodes Main10 with PQ in hardware, a picture in 0.6 to 1.6 ms.

| Way to the screen | 100 nits | 203 | 400 | 1000 | Delay, median |
|---|---|---|---|---|---|
| `drawImage` on a 2D canvas, as now | 19 | 40 | 59 | 80 | 19 to 30 ms |
| the same in `float16`, Display P3 | 19 | 40 | 59 | 80 | 34 to 48 ms |
| frames written to a `<video>` track | 100 | 205 | see below | see below | 16 to 18 ms |
| WebGPU, `toneMapping: extended` | not measured: no device | | | | |

White was at 80 nits. WebGPU gave no device on this machine on either graphics
card (`D3D12 create command queue failed with DXGI_ERROR_DEVICE_REMOVED`), so a
guest cannot be built on it alone.

Up to 300 nits the `<video>` track is exact. Above that it bends towards what
the display says it can do, which on this panel follows the brightness slider:

| White at | Peak Windows reports | 400 nits | 600 | 1000 | 4000 |
|---|---|---|---|---|---|
| 80 | 114 | 294 | 247 | 165 | 114 |
| 200 | 285 | 311 | 300 | 283 | 283 |
| 280 | 399 | 322 | 334 | 363 | 398 |
| 400 | 570 | 338 | 387 | 481 | 572 |

With the slider low, a brighter field comes out *darker* than a less bright
one. `matchMedia("(dynamic-range: high)")` is true in all four cases, so it is
not enough to tell a display where HDR is worth asking for.

## Decision

1. **A monitor in HDR is captured with `DuplicateOutput1` in FP16 and brought
   back to eight bits on the GPU,** before anything else sees the frame. Whether
   it is in HDR is read from DXGI (`IDXGIOutput6`), not from the settings. The
   division is by the white the display has now, read again every second.
2. **Ordinary colours come out exactly as they were drawn.** What is brighter
   than white is brought down to it as a whole, so it keeps its hue and loses
   only how much brighter it was.
3. **A device that cannot do this keeps the old call.** The picture is then too
   bright, as before, and the log says so.
4. **The answer to the rest of the batch is yes.** HDR reaches the screen, and
   the way that carries it is not slower than the present one. The guest is to
   paint HDR through a `<video>` track, not WebGPU, and to ask for it only while
   the display's peak is well above its white.

## Consequences

- The recording, the software encoder, the data saver and the browser guest get
  the right picture with no change of their own.
- The pass is one draw over the desktop per frame. Its cost was not measured
  apart from the rest.
- It is built where the shader compiler already is, with the
  `encode-mf-zero-copy` feature, which every Windows release has.
- Turning HDR on or off during a session is a change of mode: the duplication
  is lost and opened again, now the other way. This path was not tried live.
- An HDR film on the host reaches the guest with its highlights cut to white
  until the HDR half exists.
- Checked by a test that compares the first picture of a session, which GDI
  takes, with the next, which the duplication takes: 99, 95 and 92% of it the
  same with white at 80, 200 and 400 nits, the rest being the bright fields on
  the screen. The display was put back out of HDR afterwards.
