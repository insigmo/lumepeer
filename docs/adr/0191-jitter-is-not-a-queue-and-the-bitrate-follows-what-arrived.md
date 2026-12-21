# ADR 0191 — Jitter is not a queue, and the bitrate follows what the guest received

Status: accepted; measured on the real pair on 2026-12-21, then amended by
"The probe waits" below, which is measured in the model only
Date: 2026-12-20, amended 2026-12-21

Amends ADR 0139 (the slack), ADR 0144 and ADR 0153 (`LinkPressure`).

On the Sharp preset the host took the picture to 300 kbit/s and left it there,
on a link that lost next to nothing.

## Context

From the host's log of 2026-12-20 (reference machine → `beta`, both codecs).

- At 06:35:41–46 there was a real outage: the round trip reached 1172 ms and
  163 packets were lost. The cap went to 300 kbit/s, which was right.
- For minutes after it the frames were 1–4 KB, the congestion window allowed
  8–10 Mbit/s and almost nothing was lost, yet the cap stayed between 300 and
  450 kbit/s. The encode loop kept waiting for late acknowledgements, 25–77
  times in five seconds.

Three things in the controller made that state permanent.

1. **A late frame counted as a queue.** The loop waits while the oldest frame
   is out longer than the quickest of the last five seconds plus a slack. On a
   path whose delay jumps, frames are late with nothing in front of them.
2. **There was a dead zone.** A second spent waiting 10 % or less raised the
   cap and one spent waiting 50 % or more halved it. Anything between held the
   cap *and* restarted the count of clear seconds. Jitter lands there.
3. **The cut was blind.** Half of what was sent has nothing to do with what the
   link carries, and a full step of a half back up from just below the link's
   width built a new queue every few seconds.

## Decision

**A queue is told from jitter by its floor.** A queue stands in front of every
frame, so even the quickest acknowledgement of the last
`MEDIA_ACK_FLOOR_WINDOW_MS` (250 ms) is late. On a path that merely varies, one
gets through on time. Waiting counts towards the bitrate only while that floor
is above the five-second best by half the slack, or while nothing at all was
acknowledged in that time with frames on their way.

**The slack is the link's own jitter**: the 90th percentile of how far
acknowledgements land above the floor, learnt only while nothing is queued,
within the bounds it had. It was twice a moving average of the difference
between neighbours, which a queue moved too.

**The width is what the guest received in its best quarter of a second.** The
guest already acknowledges every frame, so the host knows the bytes. A link
that is too narrow never delivers faster than its width. One that stopped for a
moment delivers what it owed at once, faster than the encoder makes the
picture: at 110 % of the encoder's rate and up the waiting is not about the
width, and the second counts as clear.

The mean over the second was tried first and rejected. A link that keeps
stopping loses the same share of any bitrate, so lowering by that share again
and again still ended near the floor.

**The cut goes to 90 % of that width**, scaled by what the encoder really
makes, which misses its target by half in either direction. Two pressed seconds
in a row are still needed.

**There is no dead zone.** Under frames heavy enough to matter a second is
pressed from 10 % of waiting on a queue and clear below it. Under a still
desktop's light frames the threshold stays 50 % and the cut stays a halving
(ADR 0153).

**The rate the link failed at is remembered.** The way back up is a half each
second until it nears that rate, then a tenth, until the link has carried half
as much again.

**The log says why.** The five-second line carries `held_pct`,
`delivered_kbps` and `ack_ms` (50th, 90th, 99th percentile). Every move of the
cap carries its cause, the share of waiting on a queue, and the sent, delivered
and fastest rates.

## Consequences

The encode loop's decisions run in virtual time against a modelled link in
`view.rs`, so the tests are deterministic. On the old controller the test of a
wide link with jitter after an outage fails with the cap held at 450–675 kbit/s
for 35 seconds, which is the log's picture.

Means of six seeds, 118 ms round trip, target 15 733 kbit/s, from the tenth
second on, old → new:

| link | cap, kbit/s (median) | fps | ack p90, ms |
|---|---|---|---|
| 60 Mbit/s, outage, then jitter | 350 → 15 471 | 41.3 → 46.0 | 278 → 295 |
| the same, longer and rarer stalls | 749 → 11 997 | 41.7 → 42.0 | 318 → 336 |
| the same, short and frequent stalls | 300 → 15 733 | 43.6 → 52.4 | 222 → 234 |
| 12 Mbit/s | 14 730 → 12 080 | 38.9 → 51.1 | 236 → 198 |
| 12 Mbit/s with jitter | 7 137 → 10 091 | 45.6 → 46.1 | 249 → 284 |
| 6 Mbit/s | 7 016 → 6 082 | 39.5 → 50.4 | 225 → 197 |
| 6 Mbit/s with jitter | 2 577 → 4 819 | 45.7 → 46.3 | 242 → 292 |
| 2 Mbit/s | 2 277 → 2 030 | 39.6 → 50.4 | 218 → 197 |
| 1 Mbit/s | 1 268 → 1 000 | 39.1 → 50.8 | 245 → 193 |

- A link narrower than the picture gets more frames, sooner.
- A jittery link gets a many times better picture and pays 12–50 ms at the 90th
  percentile for it. That is the price of not starving it, and the first figure
  to check on the real pair.
- After a narrow stretch the last part of the way back is slower than it was:
  the remembered failure holds it to small steps until it is outgrown.
- A guest that sends no acknowledgements (before ADR 0139) is measured by what
  was sent, as before, but is cut from 10 % of waiting for the writer.

## Not verified

The model's jitter was matched to the log by frame rate only (45 a second in
both at the low cap). The real pair has not run this build. The proof there is
an A/B of at least three runs with the same codec on both sides.

## The probe waits (2026-12-21)

### What the real pair showed

Three A/B runs on `beta`, H.264 on both sides, FHD at 60 frames a second, the
builds swapped every 40 seconds. A is the old controller with the new log
lines, B is this ADR as first written.

| run (order) | A: fps host/guest, sent kbit/s, ack p90 ms | B: the same |
|---|---|---|
| 1 (A, B ×4) | 50/45, 20 564, 177 | 53/50, 20 648, 150 |
| 2 (B, A ×4) | 48/47, 20 993, 179 | 58/51, 22 298, 126 |
| 3 (A, A, B, B ×2) | 55/53, 25 783, 157 | 54/53, 19 332, 164 |

B was better in runs 1 and 2 and slightly worse in run 3. In all three it moved
the cap 27–31 times a minute, mostly by `Probing`, against 7–17 for A. The
probe stepped past the width the link had just failed at every clear second,
found the same width again, and was cut back. Each of those steps was a queue.

### Decision

A step near the bitrate the link last failed at waits for `PROBE_WAIT_WINDOWS`
clear windows (2) at first, and every such step waits the whole wait again.
When the link then falls behind at the same width (within 85 % of it), the wait
doubles, up to `PROBE_WAIT_MAX_WINDOWS` (16). A step taken from above the old
failure that held halves it again. A cut far below the remembered width right
after a step is a stall and leaves the wait as it is. A cut that is not the
answer to a step is a link that changed, and the wait starts over. Once the
link carries half as much again as the failure, or the cap is gone, the wait
is forgotten with it.

A ceiling of 32 windows was tried first. A link that widened from 6 to
60 Mbit/s after a minute of failed probes was then still held at 6.8 Mbit/s
fifty seconds later. With 16 the picture is back to the preset within that
time, which a test now holds.

Two variants were tried and dropped. Doubling the wait after any cut that
answers a step, a stall included, left a jittery 12 Mbit/s link at 5 208
kbit/s. Waiting only before the step that passes the old failure, with the
wait starting over after every stall, moved the cap 7–15 times a minute on
steady narrow links and broke two of the model's tests.

### Consequences

The model of the Consequences above, one seed, 180 seconds, from the tenth on,
B as first written → B with the waiting probe:

| link | cap, kbit/s (median) | fps | slowest ack p90, ms | cap moves a minute |
|---|---|---|---|---|
| 60 Mbit/s, outage, then jitter | 15 733 → 15 733 | 46 → 46 | 437 → 437 | 7.8 → 6.4 |
| 60 Mbit/s, longer and rarer stalls | 15 733 → 15 733 | 48 → 48 | 613 → 613 | 4.2 → 4.2 |
| 14 Mbit/s | 14 330 → 14 419 | 55 → 59 | 198 → 181 | 34.6 → 3.2 |
| 12 Mbit/s | 12 498 → 12 243 | 55 → 59 | 205 → 181 | 34.6 → 5.6 |
| 12 Mbit/s with jitter | 7 252 → 5 569 | 41 → 42 | 480 → 468 | 30.4 → 18.7 |
| 6 Mbit/s | 6 198 → 6 059 | 54 → 59 | 205 → 181 | 35.3 → 3.9 |
| 6 Mbit/s with jitter | 3 681 → 2 894 | 41 → 42 | 537 → 471 | 28.2 → 18.0 |
| 2 Mbit/s | 2 042 → 2 048 | 56 → 59 | 204 → 182 | 35.3 → 3.5 |
| 1 Mbit/s | 1 016 → 972 | 57 → 59 | 202 → 185 | 33.9 → 6.0 |

- The model reproduces the real pair's 30 moves a minute on any link narrower
  than the picture, and the waiting probe brings it to 3–6.
- A steady narrow link gets every frame and a shorter queue for about the same
  bitrate.
- A narrow link that also stalls now gets 20–25 % less bitrate, for a slightly
  shorter queue and 40 % fewer moves. This is the price of the waiting, and
  the second figure to check on the real pair.
- A link that widens is followed up more slowly after a long run of failed
  probes: up to 16 seconds before each step near the old failure.

### Not verified

The amended build has not run on the real pair. The proof there is again an
A/B of at least three runs, this time against the build of run 3.

## An outage is not a width (2026-12-21)

### What the real pair showed

Four A/B runs on `beta`, the same set-up as above. A is this ADR as first
written, B adds the waiting probe.

| run (link) | A: fps host/guest, sent kbit/s, ack p90 ms, cap moves a minute | B: the same |
|---|---|---|
| 1 (16 Mbit/s loses 4 %) | 56/52, 23 492, 156, 27 | 58/53, 26 519, 132, 18 |
| 2 (clear) | 59/58, 31 028, 126, 14 | 59/58, 31 031, 125, 10 |
| 3 (clear; the host's log restarted halfway, second half only) | 59/60, 31 426, 122, 8 | 59/58, 31 413, 124, 8 |
| 4 (clear) | 58/57, 30 065, 133, 14 | 58/57, 21 512, 132, 18 |

In run 4 B sent less. A short outage on a link that had carried 25–30 Mbit/s
cut the cap to 1–3 Mbit/s and left that as the rate the link failed at. The
way back then went in tenths, each waiting two clear seconds: 1.0 to
1.9 Mbit/s took twelve seconds.

### Decision

The link's fastest delivery of each of the last `PROVEN_WINDOWS` (10) windows
is kept. A cut whose own fastest delivery is under `OUTAGE_PERCENT` (50 %) of
the best of them is an outage: the cap still comes down, but no failure is
remembered and the wait starts over, so the way back goes in steps of a half.
A link that really narrowed fails again once its old width has left the
window, and that failure is remembered.

Waiting only before the step that passes the old failure was tried first. It
moved the cap more often and broke two of the model's tests.

### Consequences

The model, B with the waiting probe → with this:

| link | cap, kbit/s (median) | fps | slowest ack p90, ms | cap moves a minute |
|---|---|---|---|---|
| 60 Mbit/s, one 2 s outage | back 14 s after it → 3 s after it | | | |
| 60 Mbit/s, outage, then jitter | 15 733 → 15 733 | 46 → 46 | 437 → 437 | 6.4 → 6.4 |
| 14, 12, 6, 2, 1 Mbit/s | unchanged | 59 | 181–185 | 3–6 |
| 12 Mbit/s with jitter | 5 569 → 5 042 | 42 → 44 | 468 → 458 | 18.7 → 15.2 |
| 6 Mbit/s with jitter | 2 894 → 3 654 | 42 → 41 | 471 → 520 | 18.0 → 20.1 |

- A link that drops from 60 to 6 Mbit/s overshoots to 8–9 Mbit/s twice in its
  first ten seconds before its width is remembered.
- The jittery narrow links move both ways, by 10–25 %.

### Not verified

Not run on the real pair. The proof there is a run like run 4, where an
outage hits B.
