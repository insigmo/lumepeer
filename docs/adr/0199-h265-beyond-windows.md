# ADR 0199 — H.265 beyond Windows

Status: accepted in part; macOS encodes on Apple silicon and has not served a
session yet, Linux is not written, and no release is built differently
Date: 2026-12-22

Extends ADR 0190. Plan batch 09.

## What was already there

ADR 0190 chose the codec by what both ends can do, not by their systems. A guest
offers `codec-h265` only when its own WebView decodes H.265, and a host picks it
only when its hardware encoder has produced a frame. A guest without it gets
H.264 or AV1; `a_guest_that_cannot_decode_h265_asks_for_h264_then_av1` holds
that. The switch in the settings stays, with automatic as the default. None of
this changes.

## Decision

### macOS

`encode/macos_videotoolbox.rs` encodes H.265 as well, in a build with the
`h265` feature:

- The session requires a hardware encoder. macOS also has a software one, too
  slow for a live screen, and would use it without saying so.
- The probe encodes a 1920x1080 picture, not a 64x64 one. ADR 0144 found
  hardware encoders on Windows that work and refuse the small one.
- A keyframe carries its VPS, SPS and PPS, read from the format description, and
  is recognised by H.265's own NAL types.

A Mac without the hardware, a virtual machine among them, fails the probe and
goes on with H.264 or AV1 as before.

CI compiles this backend on its macOS runner and runs the H.265 test there, which
passes over the encoding when the runner has no encoder. The runner of 2026-12-22,
macOS 26 on Apple silicon under a hypervisor, had one: it encoded 1280x720
pictures, the keyframes began with their parameter sets, and a requested keyframe
came. Nobody has watched a session from such a host, and an Intel Mac has not been
tried.

### Linux: not written

VA-API has H.265, and `cros-libva` binds the parameters. What is missing is a
machine to run it on. The one Linux graphics driver here is WSL's, and its VA-API
does not start; the other Linux hosts have no encoder.

ADR 0088 is the reason not to write it blind. The H.264 encoder was correct on
paper and produced nothing a decoder could read until it met a real driver,
because drivers differ in which headers they write themselves. H.265 has more of
them, and `cros-libva` has no way to hand over a header the driver leaves out.
A Linux host goes on with H.264 or AV1.

### Which releases have it: unchanged

The feature is on in the Windows x86-64 release only. ADR 0190 records that as
the owner's decision, taken without a patent licence. Windows on Arm needs no
code, only the feature in its row of `release.yml`, and macOS the same. Each
gives the encoder to more people without a licence, so each is the owner's to
decide.

## Measured

Host on `beta` (AMD), Chrome as the guest, one relay, the rig of ADR 0200, a
scrolling 1920x1080 picture. Both codecs were asked for 8000 kbit/s.

| Picture | Codec | Frames/s | kbit/s | Input to picture, p50 / p90 |
|---|---|---|---|---|
| film-like | H.265 | 55.7 | 7 447 | 146 / 182 ms |
| film-like | H.264 | 51.4 | 12 910 | 165 / 264 ms |
| noise | H.265 | 59.9 | 8 020 | 140 / 163 ms |
| noise | H.264 | 44.3 | 34 811 | 220 / 354 ms |

The gap in bitrate is not only the codec's. AMD's H.264 encoder overshot its
target by more than half, and by four times on noise, where H.265 kept to it.
The delay follows from that: the extra traffic queues in the link.

Not measured:

- Quality. Nothing compared the pictures, so this is not a comparison at equal
  quality.
- AV1 from `beta`, which has no hardware encoder for it.
- This PC as the host. Its encoders were taking up to two seconds over a frame
  during the run, so the numbers say nothing about the codecs.

## Left open

- Watch a session from a Mac that encodes H.265, then decide its release.
- H.265 on Linux, when there is a machine with a working VA-API encoder.
- Why AMD's H.264 encoder ignores its target under peak-constrained VBR
  (ADR 0144).
