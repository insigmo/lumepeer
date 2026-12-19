# ADR 0188 — No frame-rate ceiling, a display-paced loop, and a rate that follows the display

Status: accepted
Date: 2026-12-19

The owner's request, after the live runs of
[ADR 0187](0187-sharp-has-no-frame-rate-ceiling-and-pays-for-its-frames-with-bits.md):
no ceilings at all, the most frames the host can deliver, the mid-session
refresh-rate problem fixed, and the frame rate steadier, so that a session
across the world feels as close as possible to sitting at the host.

Supersedes decision 1 of
[ADR 0136](0136-the-frame-rate-follows-the-host-display-up-to-144.md)
(`ENCODE_MAX_FPS` = 144 as a ceiling on every session) and its "asked once"
rule, and decision 4 of ADR 0187 (`SHARP_MAX_BITRATE_KBPS`). Amends
[ADR 0139](0139-the-picture-waits-for-the-link-not-the-link-for-the-picture.md) (how the
loop is paced).

## Context

What ADR 0187 left, and what its live runs on `beta` showed:

- `abr::ceiling_fps` held every session to 144 whatever the display did, and
  the macOS capture asked for at most 60 frames a second.
- `quality` was given at most 64 Mbit/s, so a 4K picture past 60 frames a
  second got fewer bits per frame than the reference.
- The encode loop read the display's refresh rate once. With `beta` switched
  from 59 to 120 Hz mid-session, the stream stayed at `target_fps=59` and fell
  from about 55 frames a second to 36 until a redial.
- The loop slept a frame interval after each *capture*, so the time a capture
  spent waiting for the display's next present pushed every later capture
  back. A loop asking for every frame of the display drifted off its presents.
- The Media Foundation H.264 encoders on the reference machine refuse 1080p at
  240 frames a second ("no usable hardware H264 encoder MFT") while taking
  144; AV1 takes 240. With no ceiling, a 240 Hz host would have had no encoder
  at all.

What the low-latency streaming systems do (Parsec, Moonlight/Sunshine, cloud
gaming research), and where Lumepeer stands:

| Technique | Lumepeer |
|---|---|
| Hardware encode, low-latency mode | already (ADR 0058/0059, 0144) |
| Decoder told to favour latency (`optimizeForLatency`) | already, `view-decoder.ts` |
| Low-latency canvas (`desynchronized: true`) | already, `view-decoder.ts` |
| Not queueing frames ahead of the link | already (ADR 0139) |
| Frame pacing off the display, no interval drift | this ADR |
| Unreliable datagrams with forward error correction, no retransmission | **not done**: media rides one reliable QUIC stream |
| Recovery by intra refresh or reference invalidation instead of keyframes | not done; follows the transport |

The last two are why the frame rate still swings on a long lossy link: on a
reliable ordered stream one lost packet holds every later frame until it is
retransmitted, a whole round trip (about 125 ms between this PC and `beta`),
and the frames behind it then arrive in a burst. ADR 0139's hold then waits
for the link, and the count of frames a second dips. That needs a transport
of its own and is left for its own decision.

## Decisions

1. **No frame-rate ceiling above the display.** `ceiling_fps` is the display's
   refresh rate, whatever it is. Only the width of the figure bounds it: the
   frame rate is a `u8` everywhere, on the wire too, so a panel faster than
   255 Hz runs at 255.
2. **`quality` takes the whole ceiling.** `named_fps` gives the `quality`
   preset every frame the display presents, whatever figure the guest named.
   The guest still names 144, because hosts up to v0.0.189 refuse a preset
   that names more; `ENCODE_MAX_FPS` stays as that wire bound and is no longer
   a ceiling on any session. `balance` (60) and `performance` (144) keep their
   own figures, under the display's rate.
3. **No bitrate ceiling on `quality`.** `SHARP_MAX_BITRATE_KBPS` is gone. Every
   frame keeps the reference budget (8 Mbit/s for 1080p at 30) at any size and
   rate: 64 Mbit/s for 1080p at 240, 153.6 for 4K at 144. The picture is still
   bounded by `MAX_STREAM_PIXELS` and the rate by the display, and a link that
   cannot carry it is what `LinkPressure` answers (ADR 0144).
4. **An encoder refused at a fast rate is built at the fastest it takes.**
   `build_at_most` tries the rate asked for, then 144, 120 and 60 below it.
   The rate it was built at becomes the loop's ceiling, for the preset and
   the adaptive ladder alike. A session never goes blank because its display
   is fast.
5. **The rate follows the display.** The loop asks the display's refresh rate
   again every `DISPLAY_RATE_RECHECK` (2 s). When it moved, the ceiling moves:
   a preset's rate through `named_fps`, the adaptive target through
   `AbrController::set_max_fps`, and the encoder is rebuilt for the new rate.
   A display that cannot say keeps the rate it had.
6. **The loop is paced by a schedule, or by the display.** A picture is due a
   frame interval after the previous one was *due*, not after it was taken; a
   loop that fell a whole interval behind starts the schedule afresh, which
   keeps ADR 0139's "a still screen is captured the moment it changes". A loop
   whose target is at least the display's rate, on a capture that waits for
   the next present (Desktop Duplication), has no clock of its own at all: the
   display paces it.
7. **macOS captures every frame the display presents.** The `CGDisplayStream`
   minimum frame time and the `SCStream` minimum frame interval are zero
   instead of 1/60.

## Measured

On this PC (NVIDIA hardware MFTs), `the_sharp_preset_is_taken_at_its_rates`:

| Codec | 60 fps | 120 fps | 144 fps | 240 fps | live change to 153.6 Mbit/s |
|---|---|---|---|---|---|
| H.264 | taken | taken | taken | refused at build | taken |
| AV1 | taken, 34 KB/frame | taken, 33 KB/frame | taken, 33 KB/frame | taken, 32 KB/frame, 62 Mbit/s spent | taken |

## Physical limits

- Desktop Duplication gives no more frames than the display presents. The
  host's display mode is the ceiling; nothing in the app is.
- Distance is a floor no software removes: light in fibre covers about
  200 km a millisecond, so a host 10 000 km away is at least 100 ms away and
  back before any router. What the app controls is that nothing adds to it:
  no queue ahead of the link (ADR 0139), no frame waiting on a retransmission
  (not yet, see Context), a decoder and a canvas that show a frame as soon as
  it is there.
- A guest whose own screen runs at 60 Hz shows at most 60 of the frames it
  receives.

## Compatibility

- New guest, host up to v0.0.189: unchanged from ADR 0187, `quality` at up to
  144 on the host's display.
- Guest up to v0.0.189, new host: the guest names 144 and the `quality` flag,
  and gets every frame the host's display has.
- No protocol change.

## Consequences

- A 240 Hz host in `quality` asks its encoder for 240 and gets it where the
  encoder takes it (AV1 here), 144 where it does not (H.264 here).
- Changing the host's display mode no longer needs a redial.
- Not measured: a display faster than 120 Hz end to end, macOS at a rate
  above 60, Linux.

## Measured live

v0.0.190 on both ends, this PC (guest) → `beta` (host, AMD hardware H.264,
display at 59 Hz), `quality`, a 60 fps canvas animation in a Chrome window on
`beta`, 2026-12-19 21:07 (`beta` time), Direct path:

- The host asked for every frame the display has: `target_fps=59`,
  `target_kbps=15733`, `preset=true`, `speed_cap=100`, no encoder refusal, no
  warning.
- Encoded 34–50 fps, 8.5–17 Mbit/s; encode 10.2–10.4 ms average, 13 ms max;
  capture 5–6 ms average, which is now the wait for the display's next present.
- The link was the limit, and a worse one than in the ADR 0187 run of the same
  afternoon: RTT 115–141 ms, about 10 lost packets a second (against about 1.5
  then), `link_cap_kbps` 4.8–11.5 Mbit/s at times, and 40–116 frames held per
  five seconds by ADR 0139's hold. The guest's overlay showed 42 fps, a queue
  delay of 76 ms (164 ms at most) and 118 lost packets.

So on this pair the frame rate swings with the link's losses, not with the
host: the case the Context names, a reliable stream that stalls on every lost
packet. The mid-session display change and a display faster than 120 Hz were
not exercised live.
