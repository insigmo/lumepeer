# ADR 0191 — Jitter is not a queue, and the bitrate follows what the guest received

Status: accepted; measured in a model and in unit tests, not yet on the real
pair of machines
Date: 2026-12-20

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
