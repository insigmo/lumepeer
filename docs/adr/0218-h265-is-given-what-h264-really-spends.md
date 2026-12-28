# ADR 0218 — H.265 is given what H.264 really spends, and is on again

Status: accepted by the owner
Date: 2026-12-28

Amends ADR 0190 (the bitrate) and takes back the switch of ADR 0216.

## Context

The owner wants H.265 used, and better than H.264 in picture and in speed. The
table of ADR 0190, measured on `beta`, says what that takes. Its AMD H.264 encoder
spends about twice what it is asked for. Set beside H.265 asked for twice as much:

| Clip | H.264 asked 3, spent | VMAF | H.265 asked 6, spent | VMAF |
|---|---|---|---|---|
| Pattern | 6.7 Mbit/s | 85.7 | 7.5 Mbit/s | 87.9 |
| Photograph | 6.0 Mbit/s | 96.0 | 6.0 Mbit/s | 96.3 |
| Text | 4.0 Mbit/s | 99.9 | 1.5 Mbit/s | 100.0 |

At 150 %, read between the rows, the pattern is still below H.264.

## Decision

**H.265 is asked for 200 % of the preset's figure**, up to 40 Mbit/s as before.

**The H.265 switch is on until a person turns it off**, and `h265-off` is read
again. `h265-on`, written by v0.0.222 alone, says nothing.

**A connect waits until the window has said what it decodes**, five seconds at
most. What a guest decodes is said when it dials and holds for the whole session. A
connect right after the start of the program was 17 ms ahead of that answer on the
stand, and the session went without H.265.

**A cut is judged over windows that need not follow one another.** ADR 0216 counted
cuts in a row. One clear second started over, and at the floor nothing was counted,
so a session on the stand still ended at 300 kbit/s and stayed there. Now each
window that shows a cut gained nothing counts, a clear one takes two back, and four
give the bitrate back.

**A queue on its way out is not a useless cut.** On a link narrowed to 4 Mbit/s the
rule of ADR 0216 gave the whole bitrate back and left 600-800 ms of queue in front
of every picture. A window counts only while what is sent arrives as it is sent: a
draining queue arrives in bursts more than three times as fast.

## Consequences

On an open link H.265 no longer halves the traffic: it spends about what H.264 did
and shows a better picture for it. On a link too thin for either, `LinkPressure`
gives both what arrives, and there H.265 has the better picture for the same bits.
A host whose H.264 encoder keeps to its target sends up to twice as much as before.

Speed was measured in ADR 0190: 11 ms a frame to encode against 12.5, the same
time to decode, and the same or more frames in a live session. The first picture
comes later, 75 to 262 ms against 26 to 70.

On the stand (two nodes, 720p, x265 in place of a hardware encoder, 330 s, the link
narrowed to 4 Mbit/s for 110 s of them): 374 of 374 clicks arrived and were seen,
50-59 frames a second on the open link and 28-46 on the narrow one. The bitrate was
back within ten seconds of the link.

Not measured: a live session on real computers with this figure and the cut of
ADR 0216.
