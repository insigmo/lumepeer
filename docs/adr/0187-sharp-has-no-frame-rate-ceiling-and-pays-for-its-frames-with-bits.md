# ADR 0187 — Sharp has no frame-rate ceiling, is never reduced, and pays for its frames with bits

Status: accepted
Date: 2026-12-19

The owner's request: the `quality` preset (shown as "Sharp") must have no
frame-rate ceiling of its own, its picture must never drop below 1080p, and it
must be able to run above 60 frames a second where the host can. Every frame
must stay at least as sharp as a frame of the old Sharp: 8 Mbit/s for 1080p at
30. `balance` and `performance` stay as they are.

Supersedes, for `quality` only, decision 2 of
[ADR 0136](0136-the-frame-rate-follows-the-host-display-up-to-144.md) (the
preset's 30 fps) and its consequence "the bitrate a preset pins did not move".
Amends [ADR 0064](0064-a-quality-preset-is-a-target-not-a-ceiling.md) (what
bitrate a preset pins), [ADR 0144](0144-the-host-keeps-up-with-its-encoder-and-its-link.md)
(the encoder-speed reduction no longer applies to `quality`) and
[ADR 0060](0060-the-guest-names-the-picture-size-it-will-draw.md) (the guest's box
no longer reduces a `quality` picture).

## Context

What `quality` was, read from the code rather than from the earlier ADRs:

- **Size.** `toolbar.ts` `scalePercentFor('quality')` is 100 % of the host's
  captured screen, so the preset itself never shrank anything. Three other
  things did, all on the host (`view.rs`, the encode loop): the guest's own
  window box (`StreamSizeRequest`, ADR 0060, `scale::fit_within`), the
  encoder-speed cap that hands a slow encoder down to 50 % of each side
  (`EncodeSpeed`, ADR 0144), and the ADR 0018 budget for a guest that names no
  box. On a 1080p host a window smaller than 1080 device lines, or one slow
  second of encoding, made the picture smaller than 1080p.
- **Frame rate.** `PRESET_FPS.quality = 30`, sent as
  `QualityAdjust { target_fps: 30, target_bitrate_kbps: 0 }` and held under
  the host display's refresh rate and `ENCODE_MAX_FPS` = 144 (ADR 0136).
- **Bitrate.** The host ignored `target_bitrate_kbps`. A named preset pinned
  `abr::pinned_target`, which took the bitrate from `QualityTarget::default()`,
  that is `ENCODE_DEFAULT_BITRATE_KBPS` = 8 000 kbit/s
  (`crates/core/src/constants.rs`). The same constant is where the adaptive
  controller starts when no preset is named, and what `EncoderConfig::default`
  builds an encoder with. So every preset spent 8 Mbit/s: `quality` on 30
  frames, `balance` on 60, `performance` on up to 144.

Raising the frame rate alone would have halved the bits of every frame at 60
and cut them to a fifth at 144. The hardware encoders budget each frame by the
rate they are told (ADR 0136), so the bitrate has to move with the rate.

## Decision

1. **`quality` asks for 144 frames a second**, the same as `performance`
   (`PRESET_FPS`). The host holds it under its display's refresh rate and
   `ENCODE_MAX_FPS` exactly as before, so the preset has no ceiling of its
   own: a 60 Hz host gives 60, a 144 Hz host 144, a host without a hardware
   encoder the 30 of software AV1 (`SOFTWARE_AV1_MAX_FPS`).
2. **The guest says it is `quality`** with the `target_bitrate_kbps` field of
   the `QualityAdjust` it already sends: `ENCODE_DEFAULT_BITRATE_KBPS` (the
   bitrate of a 1080p picture at 30) for `quality`, 0 for the other two. The
   field has been in the protocol since its first minor and no host acted on
   it, so there is no minor bump. The host holds a non-zero value to
   `ABR_MIN_BITRATE_KBPS..=ENCODE_DEFAULT_BITRATE_KBPS` (an untrusted peer's
   number), keeps it in `StreamCaps.sharp_kbps` with the rest of the preset so
   a redial or a resume keeps it (ADR 0119), and the guest repeats it to a new
   session in the old window (ADR 0144).
3. **The bitrate follows the pixels and the frames.** Under `quality` the
   encode loop pins `abr::sharp_bitrate_kbps(reference, width, height, fps)`
   for the picture it actually encoded and the rate it actually runs at:
   `reference × (width × height / 1920 × 1080) × (fps / 30)`, never below the
   reference and never above `SHARP_MAX_BITRATE_KBPS` = 64 000 kbit/s. Every
   frame gets what a 1080p frame at 30 got: 8 000 / 30 = 267 kbit, 33 KB.
4. **A `quality` picture is never reduced.** The encoder-speed cap does not
   apply to it (a slow encoder makes fewer frames instead of smaller ones,
   which is the old owner rule for this preset: sharpness before smoothness),
   and the guest's box is widened to the captured screen
   (`view.rs` `sharp_box`) up to `MAX_STREAM_PIXELS`. A host screen above
   1080p is sent at its own size; a 1080p screen at 1920x1080. A screen
   smaller than 1080p is sent at its own size too: enlarging it would invent
   detail and spend bits sending it. What still reduces it is what was always
   a hard limit: an encoder that refuses the size (ADR 0074, ADR 0135) falls
   back to the ADR 0018 budget, and a screen past `MAX_STREAM_PIXELS` keeps
   the guest's box.
5. **A link that cannot carry it brings it down**, as for every preset:
   `LinkPressure` (ADR 0144, ADR 0153) halves the pinned bitrate while the
   loop mostly waits on the link and climbs back by half again per clear
   window. The adaptive controller stays off under a preset (ADR 0064).
6. **`balance` and `performance` do not change**: 83 % / 720p of the screen,
   60 / 144 frames a second, 8 Mbit/s. Nothing in the request is a reason to
   move them, and moving them would change what every existing session sends.

### The numbers

| picture | rate | pinned | per frame |
|---|---|---|---|
| 1920x1080 | 30 | 8.0 Mbit/s | 33 KB (the reference) |
| 1920x1080 | 60 | 16.0 Mbit/s | 33 KB |
| 1920x1080 | 120 | 32.0 Mbit/s | 33 KB |
| 1920x1080 | 144 | 38.4 Mbit/s | 33 KB |
| 2560x1440 | 60 | 28.4 Mbit/s | 59 KB |
| 3840x2160 | 60 | 64.0 Mbit/s | 133 KB |
| 3840x2160 | 144 | 64.0 Mbit/s (cap) | 56 KB, 42 % of the reference |
| 1366x768 | 60 | 8.1 Mbit/s | 17 KB, 51 % (same bits per pixel) |

Linear in the frames is the conservative choice. A moving desktop changes less
between frames that are closer together, so an encoder needs less than twice
the bits for twice the frames; the pinned figure is a ceiling for the
encoder's variable rate control (ADR 0059, ADR 0144), and a still or slowly
moving screen spends a small part of it. What linear buys is that no frame is
ever budgeted below the old Sharp.

Why 64 Mbit/s for the cap: it is the reference budget for every frame of a 4K
picture at 60 and of every 1080p rate up to 144, and one second of it,
8 000 000 bytes, still fits `MAX_MEDIA_FRAME_BYTES` (8 MiB), the bound every
encoded frame is checked against. A compile-time assertion beside the existing
one for `ABR_MAX_BITRATE_KBPS` holds that. The adaptive ceiling
`ABR_MAX_BITRATE_KBPS` (25 Mbit/s) is untouched: the controller does not run
under a preset.

### The encoders

- **Media Foundation (Windows)**, measured on the reference machine with
  `encode::windows::tests::the_sharp_preset_is_taken_at_its_rates`, a moving
  1080p picture arriving at the declared rate:

  | codec | rate | pinned | spent | per frame | live change to 64 Mbit/s |
  |---|---|---|---|---|---|
  | H.264 | 60 | 16.0 | 1.7 Mbit/s | 3.5 KB | taken |
  | H.264 | 120 | 32.0 | 3.7 Mbit/s | 3.8 KB | taken |
  | H.264 | 144 | 38.4 | 4.5 Mbit/s | 3.9 KB | taken |
  | AV1 | 60 | 16.0 | 16.3 Mbit/s | 34.0 KB | taken |
  | AV1 | 120 | 32.0 | 31.8 Mbit/s | 33.1 KB | taken |
  | AV1 | 144 | 38.4 | 37.8 Mbit/s | 32.8 KB | taken |

  Every rate and bitrate was accepted. The H.264 MFT's peak-constrained VBR
  spends only what the picture needs (the synthetic picture scrolls by whole
  blocks, which motion search finds exactly); the AV1 MFT spends its budget.
  AMD's H.264 MFT on `beta` takes the same `ICodecAPI` mean and peak
  properties; see the live run below.
- **VideoToolbox (macOS)** takes the figure as `AverageBitRate`, an `i32` of
  bits per second: 64 Mbit/s is 3 % of its range. Not run.
- **VA-API (Linux)** passes it in the rate-control buffer as a `u32` of bits;
  `level_idc` is chosen from the macroblock rate, and 1080p above 60 frames a
  second is already level 5.1 or 5.2, whose bitrate limits (240 Mbit/s and up)
  are far above the cap. A constant-QP-only driver steers its QP by the frame
  budget `bitrate / fps`, which this keeps constant. Not run.
- **libaom (software AV1)** runs at 30 at most and is asked for
  `SOFTWARE_AV1_BITRATE_PERCENT` of the figure, so a host without a hardware
  encoder is where it was: 1080p at 30, 8 Mbit/s of H.264 equivalent.

## Physical limits

- Desktop Duplication delivers no more frames than the display presents. A
  60 Hz host gives `quality` 60 frames a second and no more; more needs a
  faster display mode on the host.
- The guest's "Host's screen resolution" switcher cannot raise the refresh
  rate. Hosts fold their mode list to one mode per resolution, keeping the
  current rate where that resolution has it and the highest otherwise
  (`capture::fold_display_modes_by_resolution`), and the guest only picks a
  resolution. The encode loop also reads the refresh rate once, when it
  starts, so a mode change made some other way takes effect from the next
  media stream.
- The macOS capture still asks `CGDisplayStream` for a minimum frame interval
  of `1 / ENCODE_DEFAULT_FPS` (60), so a Mac host stays at 60 even on a faster
  panel. Left as it is: it is unmeasured on any Mac with a faster panel, and
  the Mac VM's window server has crashed on capture changes before (ADR 0150,
  ADR 0185).
- A guest whose own screen runs at 60 Hz shows at most 60 of the frames it
  receives.

## Compatibility

- A new guest and an old host: the old host ignores the field and runs
  `quality` at its display's rate on 8 Mbit/s, so each frame gets half the
  bits at 60 until the host updates.
- An old guest and a new host: the guest sends 30 and 0, and gets exactly what
  it got before.

## Consequences

- Sharp on a 60 Hz 1080p host is 1080p at 60 on up to 16 Mbit/s instead of
  1080p at 30 on 8, and the picture no longer shrinks with the guest's window
  or a slow second of encoding.
- A session in Sharp can ask the link for up to 64 Mbit/s. Over a slower
  link the cap comes down within two seconds of the loop waiting on it, as it
  already did for 8 Mbit/s.
- A slow host in Sharp shows fewer frames rather than a smaller picture.
- Not measured live: macOS, Linux, VA-API, VideoToolbox, NVIDIA and Intel
  hosts, and 120 frames a second over a link that can carry 32 Mbit/s.

## Measured live

2026-12-19, v0.0.189 on both sides. Guest: this PC (Windows, 3840x2160 at
60 Hz). Host: `beta` (Windows, AMD Radeon integrated graphics, hardware H.264
MFT, 1920x1080 at 59 Hz). Direct QUIC path over the internet, no relay.
Quality set to Sharp; a page animating at 60 frames a second in Chrome on the
host for about two minutes.

| Measure | Value |
|---|---|
| Picture (guest stats) | 1920x1080, H.264 |
| Host target (`encode loop` report) | `target_kbps=15733 target_fps=59 target_scale=100 preset=true speed_cap=100` |
| Frames a second encoded on the host, 5 s periods | 52-56, mostly 54-56 |
| Frames a second on the guest | 56-57 |
| Bitrate on the guest | 15.1-16.0 Mbit/s (one 18.2 reading at the start) |
| Frame size, average | 32-35 KB |
| Host encode time | 9.1 ms average, 12-14 ms peak |
| Round trip | 119-137 ms |
| Lost packets | about 1.5 a second (213 over the run), no relay fallback |

- 15733 is the rule at work: the host display runs at 59 Hz, so the
  reference 8000 kbit/s at 30 becomes 8000 x 59 / 30. 59 Hz is the ceiling
  Desktop Duplication gave; nothing in the app capped it lower.
- Average frames of 32-35 KB match the 33 KB a frame of the old 1080p30 on
  8 Mbit/s carried, which is what the bitrate scaling is for.
- The AMD encoder took the bitrate: the host log has no warning and no
  refused bitrate change for the session.
- The 3-7 frames a second short of 59 are frames the encode loop held
  (`held=` 0-12 a period) while the link was busy, not frames the encoder
  missed: encoding took 9 ms of a 17 ms frame budget.

### The same pair at 120 Hz

`beta`'s driver also offers 100 and 120 Hz at 1920x1080. For a second run its
display was switched to 120 Hz for a few minutes (a temporary mode, not
written to the registry) and switched back to 59 Hz afterwards.

- Switched mid-session, the stream kept the rate it started with, as the
  encode loop reads the refresh rate once: `target_fps=59`. It was worse than
  "unchanged", though: 36 frames a second instead of 55. With frames arriving
  every 8.3 ms and the loop wanting at least 16.9 ms between them, it takes
  every third frame, 25 ms apart, so a mode change mid-session drops a stream
  below the rate it had. A redial fixed it.
- After a redial (the host's session process restarted, the guest reconnected
  by itself): `target_kbps=32000 target_fps=120 target_scale=100`, the picture
  still 1920x1080. Over about 90 s the host encoded 48-89 frames a second,
  around 72 on average, so more than 60 frames a second works end to end.
- 120 was not reached because of the link: it carried 8-26 Mbit/s, the link
  cap from the loop's own pressure signal went down to 3-13 Mbit/s
  (`link_cap_kbps`), loss rose to about 7 packets a second, and the loop held
  50-160 frames per 5 s period. This is the congestion control doing what
  decision 5 relies on.
- The AMD encoder took 32 Mbit/s without a refusal, but its 9.2 ms average
  per frame sits just above the 8.3 ms a frame has at 120, so on this host
  the encoder alone would stop somewhere around 100-110 frames a second.
