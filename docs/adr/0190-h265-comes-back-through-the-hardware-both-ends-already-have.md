# ADR 0190 — H.265 comes back, through the hardware both ends already have

Status: proposed — built behind the `h265` feature, in no release build
Date: 2026-12-20

Revises [ADR 0072](0072-h265-is-removed-and-av1-is-the-only-codec-above-the-baseline.md),
which removed H.265 because three patent pools charge for it. Follows
[ADR 0067](0067-codec-negotiation-guest-advertises-host-intersects.md) and
[ADR 0186](0186-lumepeer-is-free-with-voluntary-donations.md).

## Context

The host `beta` (Ryzen 7 5700U) has a hardware H.265 encoder and no AV1 one,
so AV1, the codec this project prefers, is not available there in hardware.
Its link is thin. A paced UDP stream from it to the guest, without Lumepeer
(2026-12-20, one run of 10 s per rate, over the tailnet), lost nothing at
1 and 3 Mbit/s, 4 % at 6 Mbit/s, 51 % at 10 Mbit/s and 44 % at 16 Mbit/s. On
such a link the picture is as good as the codec makes a few megabits.

Three 2 s clips at 1080p60, encoded on `beta` by `MediaFoundationEncoder` with
this project's own settings and scored against the source (2026-12-20, one run
each): a synthetic pattern, a slow zoom into a photograph, scrolling text.

| Clip | Asked | H.264 spent | VMAF | H.265 spent | VMAF |
|---|---|---|---|---|---|
| Pattern | 1 Mbit/s | 2.6 Mbit/s | 55.3 | 1.1 Mbit/s | 69.7 |
| Pattern | 3 Mbit/s | 6.7 Mbit/s | 85.7 | 3.5 Mbit/s | 80.0 |
| Pattern | 6 Mbit/s | 13.5 Mbit/s | 92.8 | 7.5 Mbit/s | 87.9 |
| Photograph | 1 Mbit/s | 2.0 Mbit/s | 83.8 | 1.0 Mbit/s | 85.5 |
| Photograph | 3 Mbit/s | 6.0 Mbit/s | 96.0 | 3.0 Mbit/s | 94.2 |
| Photograph | 6 Mbit/s | 12.1 Mbit/s | 97.7 | 6.0 Mbit/s | 96.3 |
| Text | 1 Mbit/s | 1.9 Mbit/s | 91.8 | 1.0 Mbit/s | 80.3 |
| Text | 3 Mbit/s | 4.0 Mbit/s | 99.9 | 1.5 Mbit/s | 96.7 |
| Text | 6 Mbit/s | 4.2 Mbit/s | 100.0 | 1.5 Mbit/s | 100.0 |

Two things are in that table. H.265 reaches about the same score for roughly
half the bits. And this AMD H.264 encoder spends about twice the bitrate it is
asked for on a moving picture, where its H.265 encoder keeps to it, also after
a live cut from 16 Mbit/s. Encoding took 11 ms a frame against 12.5 ms.

The guest decodes it as fast as H.264 once it runs. WebView2 158 on the RTX
3070 guest, fed the pattern clip at 60 frames a second, seven runs: the median
was 1.2 to 1.8 ms a frame for both. Starting is slower: the first H.265 frame
came out after 75 to 262 ms, against 26 to 70 ms for H.264, and the next 3 to
13 frames queued behind it. After that no H.265 frame took over 16 ms. No picture was
held back and no flush was needed.

Random 8x8 blocks, which no screen shows, went the other way: scrolled at
about 5.8 Mbit/s, H.264 scored 99.9 and H.265 92.5.

### In a live session

`beta` to the guest, 1080p at 59 Hz, the Sharp preset, one clip playing
throughout, the host alternating every 40 s between this build and v0.0.192;
two runs of eight stretches, the second in the opposite order. Medians of the
5 s periods:

| | H.265 | H.264 |
|---|---|---|
| Link clear, host fps | 59 | 59 |
| Link clear, spent | 15.9 Mbit/s | 31.4 Mbit/s |
| Second run, bitrate mostly cut: host fps | 48 | 41 |
| Second run: guest fps | 46 | 40 |
| Second run: spent | 0.7 Mbit/s | 2.1 Mbit/s |

On a clear link both show every frame and H.265 halves the traffic. When the
cap fell, H.264 could not follow it, spending 1.2 to 1.6 Mbit/s against a cap
of 0.3, and H.265 nearly did, at 0.4 to 0.5. The first run mixed clear and cut
stretches unevenly, so its overall medians, 53 and 58 fps, compare the link and
not the codecs.

The cap itself looks wrong in the second run: it stayed at or near its
0.3 Mbit/s floor while 0.4 to 0.5 Mbit/s went out almost without loss, over a
link that had carried 31 Mbit/s a few minutes before. The delay was swinging,
and a late acknowledgement is what cuts it (ADR 0139, ADR 0144). No test of the
link ran at the same moment, so this is not settled.

The first start of the app did not offer H.265 at all, most likely because the
probe decode gave up after 2 s; the answer holds until the app closes. Its
restarts right after answered within 1.3 s. The wait is 10 s now; the slow
first start has not been reproduced.

## Decision

**H.265 is negotiated between AV1 and H.264**, when the guest's `WebView`
decodes it and the host has a hardware encoder that has just produced a
picture. Software AV1 stays below hardware H.264. The host half is Windows
only, through Media Foundation; VA-API and VideoToolbox refuse it.

**This project ships no H.265 codec.** Not x265, which is GPL and would spend
the host's processor, and not a decoder. The encoder is the graphics driver's
and the decoder is the one WebView2 already drives.

**Wire byte 2 and the string `codec-h265` are in use again.** ADR 0072 kept
the byte free. A guest that does not send the string is never sent H.265.

**The guest is told the picture's size.** Given an H.265 stream and no size,
WebView2 158 answered a 1920x1080 picture cropped to 1280x720; it reads the
size of H.264 for itself. `hevcPictureSize` reads it from the stream's
sequence parameter set.

**It is all behind the `h265` feature, and no release build has it.** Without
it a host never asks Windows for the encoder and a guest never advertises the
codec.

## What the patents cost

Read on 2026-12-20, from the pools' own pages where they could be opened. This
is not legal advice.

- **Being free of charge is not an exemption.** Access Advance's FAQ answers
  the question directly: HEVC software that users download needs a licence in
  general, with exceptions it decides case by case.
- **The 2016 waiver does not clearly fit.** As reported then, it covers
  application software installed after the device was bought whose encoding or
  decoding runs entirely on a general-purpose processor. This uses the
  graphics hardware. The policy's own text could not be opened, nor could it
  be confirmed that it is still in force.
- **The price, if a licence is needed.** Access Advance, July 2026, for HEVC
  software: $1.00 a copy in its region 1 and $0.50 elsewhere with the
  trademark discount, against a yearly credit of $25,000 for a licensee in
  good standing, given as $6,250 a quarter. That is zero for up to about 6,250
  region 1 copies a quarter. The Via LA pool, run by an Access Advance
  subsidiary since 2025-12-15, lists the first 100,000 units a year at $0.
- **What is not settled.** No page read says whether a program that only calls
  a codec already in the device needs a licence of its own. Holders outside
  both pools are covered by neither.

So there is no route with no risk at all except not shipping H.265. The
route that comes closest is a written answer from Access Advance that this
program needs no licence, or a signed licence inside the free allowances.

## Still open

- The owner's decision to ship it, after that answer.
- The bitrate cap falling on delay alone, above.
- Why the AMD H.264 encoder spends twice what it is asked for, which matters to
  every session that stays on H.264.
