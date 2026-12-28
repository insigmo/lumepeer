# ADR 0190 — H.265 comes back, through the hardware both ends already have

Status: accepted by the owner on 2026-12-20 — in the Windows x86-64 release,
with no patent licence; extended to every release on 2026-12-22 by
[ADR 0199](0199-h265-beyond-windows.md)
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

The decoder keeps to the size it was told. Until 2026-12-24 it was told once,
so when the host's screen changed its resolution, or the guest went to another
monitor, the window stayed with a picture of the old size. A key frame of
another size now gets a decoder of its own.

**It is behind the `h265` feature, and the Windows x86-64 release is built
with it** (`release.yml`, `Taskfile.yml`). The other five release targets —
Linux x86-64 and Arm, macOS Intel and Apple silicon, Windows Arm — are built
without it, and so is every `cargo build` by default. Without the feature a
host never asks Windows for the encoder and a guest never advertises the
codec. CI runs clippy and the tests on Windows both with and without it.

**Nothing changes in the order.** Hardware AV1 first, then hardware H.265,
then hardware H.264, then software AV1.

**A session that cannot use H.265 leaves it by itself, without a black
screen.** A host whose probe fails never offers it. A host whose H.265
encoder fails in a session (`EncoderFailed` or `NoEncoder` while on H.265)
gives H.265 up until it restarts and closes the media stream; the guest's
redial is encoded in what it would have had without H.265. A guest whose
`VideoDecoder` fails on H.265 — an error, or a configuration it throws on —
keeps the last picture on screen, drops the H.265 frames and asks the host
through `view_h265_failed` for another of the encoders the host announced
(ADR 0143): hardware H.264 first, which every guest decodes, then AV1. The
pick holds for the session, and that process declares no H.265 again until it
is restarted. No protocol change: every host that has H.265 speaks
`EncoderSelect`. There is no software H.265 fallback anywhere, and the
sandboxed decoder worker is never handed H.265.

**One switch, "H.265 video", on by default**, in the settings, shown only in
a build with the feature. Off, the host does not offer it, the guest does not
declare it and the main window does not probe for it. It is a file in the
account's directory (`h265-off`), kept by the client and, through the
host channel's `Request::H265`, by the session host that hosts the machine.
It takes effect from the next session; a running one keeps its codec.

**The update channel can switch it off, without a release.** The manifest the
clients already fetch, `latest.json` and the beta channel's `beta.json`, may
carry `"h265": false`. A client or session host that reads it stops using
H.265 from its next session and keeps the word on disk (`h265-off-by-channel`),
offline and across restarts, until a manifest says `"h265": true`. A manifest
without the field, one that does not parse or one that does not arrive changes
nothing. The flag can only turn H.265 off: `true` takes back the channel's own
"off" and does not override the person's switch. It adds no request, no
server and no data: it is one more field in a file already fetched. The
release workflow carries the field over from the previous manifest, so a new
release does not drop it. How to use it is in
[docs/h265-remote-off.md](../h265-remote-off.md).

## Amended 2026-12-27: a worse picture and late answers

A person reported that since H.265 the picture is much worse and that clicks
seem to do nothing. Neither was reproduced: there is no log and no reading of
the statistics from that session. Two causes were found in the code.

**The same figure is not the same picture.** A preset names one bitrate for
every codec. In the table under Context, at the same bitrate *asked for*, H.265
scored below H.264 in six of nine rows, above it in two and level in one,
because the AMD H.264 encoder spends about twice what it is asked for. H.265 is
therefore asked for 150 % (200 % since
[ADR 0217](0217-h265-is-given-what-h264-really-spends.md)) of the preset's figure, up to 40 Mbit/s, the most of
level 5.1, which the guest's decoder is configured for. That is still less than H.264 spent on
that machine. On a host whose H.264 encoder keeps to its target it is half as
much traffic again. The guest's own ceiling (ADR 0196) and `LinkPressure`
(ADR 0144) hold it as before; the adaptive controller without a preset is
unchanged.

**Nothing noticed a decoder that is too slow.** The host is told that a frame
arrived, not that it was shown, and `VideoDecoder` queues without a bound. With
a decoder slower than the stream every picture is shown later than the one
before, so a click works and its result is seen seconds afterwards. A window
whose H.265 decoder has held a picture for more than 250 ms for three seconds
on end now leaves H.265 as it does when the decoder fails, and the host goes on
in H.264. One slow start or a stutter does not count.

Not measured: the picture at 150 % on a real encoder, and the leaving on a guest
that is really too slow, which is tested against a model of a decoder only.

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

## The risk the owner accepted

On 2026-12-20 the owner decided to ship H.265 in the Windows x86-64 release
**without a licence from any patent pool and without a lawyer having looked
at it**. Access Advance's FAQ (https://accessadvance.com/faq/) says that HEVC
software users download, free of charge or not, needs a licence in general.
So the risk accepted is a claim, by a pool or by a holder outside both pools,
that this program infringes HEVC patents and owes royalties for every copy
distributed, possibly for copies already distributed. Nothing here settles
that question, and no licence is claimed.

What limits it: the program carries no H.265 codec, encoder or decoder, and
uses only the one the machine already has; it can be switched off on every
installed copy from the update channel within one check, without a release;
the downloads are counted per quarter and per year by
`tools/windows-downloads.py` against the free volumes above. The steps that
remain the owner's — a patent lawyer, the licences, the legal entity, what to
do with a letter — are in `docs/release-readiness/OWNER-TODO.md`.

## Still open

- A patent lawyer's review, and the licences, listed in OWNER-TODO.
- The bitrate cap falling on delay alone, above; worked on separately.
- Why the AMD H.264 encoder spends twice what it is asked for, which matters to
  every session that stays on H.264.
- A session host installed from the `.msi` checks no update channel of its
  own (ADR 0169 §8), so it hears the channel's "off" only from a client of
  the person's that has checked; until then that host may still offer
  H.265.
