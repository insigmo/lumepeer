# ADR 0189 — The picture rides QUIC datagrams with forward error correction, and a lost frame is repaired by a keyframe

Status: accepted
Date: 2026-12-19

The owner wants a session across the world to feel like sitting at the host:
the most frames the host can make, and no freezes.
[ADR 0188](0188-no-frame-rate-ceiling-a-display-paced-loop-and-a-rate-that-follows-the-display.md)
removed the last ceilings and measured what was left. This PC → `beta`,
`quality` at 59 Hz, RTT 115–141 ms, about 10 lost packets a second: 34–50
frames a second instead of 59, and 40–116 frames held per five seconds by
[ADR 0139](0139-the-picture-waits-for-the-link-not-the-link-for-the-picture.md)'s
hold. That ADR named the cause and left it for its own decision: this one.

Amends [ADR 0139](0139-the-picture-waits-for-the-link-not-the-link-for-the-picture.md)
(what an acknowledgement counts on the new path) and
[ADR 0059](0059-the-host-encodes-for-latency-and-measures-congestion-honestly.md)
(the writer task now owns either transport).

## Context

Every encoded frame goes on one reliable, ordered QUIC stream
(`open_media_stream`). When one of its packets is lost, QUIC retransmits it
after about a round trip, and every byte behind it on the stream — later
frames included — waits for that retransmission before the guest can read
it. At 10 losses a second and 125 ms of round trip, the stream stands still
for a large share of every second, the frames behind each loss arrive in a
burst, the acknowledgements of ADR 0139 report a link far behind its best
case, and the hold drops the frames the encoder would have made. That is the
swing the owner sees.

What the low-latency systems do instead (Parsec's BUD protocol,
Moonlight/Sunshine, the NSDI '25 per-frame FEC work, RTP over QUIC and MoQ):
unreliable datagrams, so one loss delays nothing else; forward error
correction inside each frame, so most losses cost nothing at all; and, for a
frame that is lost for good, a recovery the decoder can start from — an intra
frame, an intra refresh, or reference invalidation — behind a playout buffer of
a few milliseconds.

What the transport offers. Both of Lumepeer's transports are `noq` 1.3
underneath (iroh's `Connection` wraps it, and the obfuscated transport of
ADR 0052 uses it directly), and `noq` implements RFC 9221 datagrams:
`send_datagram_wait`, `read_datagram` and `max_datagram_size`, on by default in
both directions, congestion controlled like any other packet (the
loss-tolerant Cubic of ADR 0144 included) and never retransmitted. The
obfuscated endpoint seals every UDP datagram whatever it carries, so
application datagrams cross it unchanged; its MTU upper bound already leaves
room for the envelope (ADR 0153), and `max_datagram_size` follows the path's
discovered MTU on either transport, relay paths included.

## Decisions

1. **Datagrams, not a stream per frame.** One QUIC stream per frame, reset when
   the frame goes stale, was the alternative. It keeps one frame's packets
   reliable, so a loss still costs that frame a round trip, and the frame
   after it is decoded only once that one is — the freeze is shorter, not
   gone. Datagrams with FEC repair a loss within the frame's own arrival, and
   lose nothing else when they cannot. Every frame is split into equal shards
   that each fit `max_datagram_size` (read for every frame, so an MTU change or
   a move to the relay is followed at once), each sent as one datagram with a
   29-byte header: version, frame id, keyframe flag, capture timestamp, frame
   length, block index and count, shard index, data and parity shard counts.

2. **Reed–Solomon over GF(2⁸), per block of at most 64 data shards, adaptive
   to the loss the host measures.** A systematic Cauchy code
   (`lumepeer_net::fec`): any `k` of a block's `k + m` shards rebuild it. A
   frame larger than 64 shards is cut into blocks of near-equal size, and the
   blocks' shards are sent interleaved, so a burst of losses is spread over
   several blocks rather than taking one whole. The parity share starts at
   20 % (Sunshine's default) and follows the packet loss QUIC itself counts on
   the host's own path, over windows of a second: 10 % plus four times the
   loss, between 10 % and 50 %, and at least one parity shard per block. The
   host measures this rather than the guest because QUIC already knows exactly
   which of the host's packets were lost, and the guest could only infer it
   from shards that may still be on their way.

3. **A frame lost for good is repaired by a keyframe the guest asks for on the
   media connection, not by a time budget.** The guest decodes in order. When
   the frame it is waiting for cannot be completed — a later frame has started
   arriving and 30 ms more brought nothing, or it has had no packet for
   300 ms — it is declared lost: the guest shows the last picture, skips every
   frame until an intra frame, and sends the lost frame's id on its datagram
   control stream. The host forces a keyframe when that id is at or after the
   last keyframe it sent, and ignores it otherwise, because a keyframe already
   on its way repairs the loss. This replaces the control channel's
   one-per-second keyframe budget on this path: a loss is repaired in about a
   round trip, and a guest asking about an old frame cannot make the host send
   anything. A still screen still gets its keyframe (ADR 0154's snapshot).
   A keyframe is sent with twice the path's parity (still at most 50 %):
   it is the repair, and when a loss burst takes it as well, the picture
   stays frozen for another round trip and another keyframe, which the first
   live run showed happening several times in a row.
   Intra refresh and reference invalidation would repair without the keyframe's
   size, but the Media Foundation encoders expose them per vendor and the
   webview's decoder must accept a stream that recovers without an IDR; both
   are left until FEC alone is measured.

4. **The playout buffer is the reordering budget, nothing more.** A complete
   frame is handed on the moment it and every frame before it are resolved;
   nothing waits for a schedule. Only a frame that is incomplete waits, for the
   30 ms (or 300 ms) of decision 3. Reassembly holds at most 128 frames and
   32 MiB, and drops anything older than the frame being waited for: a guest
   that cannot keep up loses frames rather than memory.

5. **ADR 0139's acknowledgements count resolved frames.** On the datagram path
   the guest acknowledges the newest frame id up to which every frame is
   either delivered or declared lost. Frame ids are the count of frames the
   host handed its writer, the same number ADR 0139's `FrameAcks` keeps, so the
   hold works unchanged: it still keeps frames from queueing in front of the
   link, and it no longer sees a round-trip stall behind every loss.
   `LinkPressure` (ADR 0144) reads the hold, so it too sees only real queueing.
   A frame declared lost is a lost frame in the guest's receiver report, so
   the adaptive controller still hears about losses FEC could not repair.

6. **Negotiated on the media connection; old peers keep the stream.** The
   guest offers by opening a tagged stream, `D`, with a one-byte version, the
   same shape as ADR 0139's `K` stream; a host that predates this skips it. A
   host that accepts — datagrams supported on the connection, and a datagram
   large enough for a shard — writes a one-byte switch frame, `D`, on the video
   stream after the frame it is on, and sends every later frame as datagrams.
   A guest that never offered never sees the switch frame, so neither side
   needs a protocol minor of the control channel. The stream stays open with
   nothing on it, and its end still tells the guest the media session ended.
   `LUMEPEER_MEDIA_STREAM_ONLY=1` on the guest withholds the offer, for an A/B
   on the same build.

## Consequences

- One lost packet no longer stops the picture: it costs nothing when parity
  covers it, and one frame plus a keyframe's round trip when not. The hold of
  ADR 0139 no longer fires on every loss.
- Parity costs 10–50 % more bits on the wire for the same picture. On a clean
  link that is 10 %; the encoder's bitrate is unchanged, so on a link that
  cannot carry the extra the hold and `LinkPressure` bring the picture down
  as before.
- A forced keyframe is the price of an unrepaired loss, and it is several
  times a P-frame. FEC is meant to make this the rare case; on beta it was
  not yet (see Measured live).
- Recording is unchanged: the writer records the frame it sends, whichever
  transport carries it.

## Measured live

2026-12-19, this PC → `beta` over the direct obfuscated path (RTT about
115–130 ms), `quality` (target 59 fps, 15.7 Mbit/s), H.264 on beta's AMD
encoder, moving content (`e2e/matrix/agent.py --motion`: 80 moving squares at
about 60 fps), one optimised pilot build of this branch on both ends.
`e2e/matrix/media_ab.py --seconds 90 --rounds 3` alternated a run with
`LUMEPEER_MEDIA_STREAM_ONLY=1` on the guest and one without; every run
measured 90 s after a 10 s warm-up. The two transports never ran at the same
time, so each pair saw a different stretch of beta's link.

| round | transport | pictures/s mean (min) | longest gap ms mean / max | gaps > 100 ms | frames lost (never shown) | host QUIC lost packets/s |
|---|---|---|---|---|---|---|
| 1 | stream    | 31.2 (29.9) | 133 / 254  | 29 | 0 (0)   | 0.8 |
| 1 | datagrams | 31.0 (24.9) | 147 / 653  | 13 | 13 (58) | 1.4 |
| 2 | stream    | 30.7 (27.1) | 153 / 527  | 49 | 0 (0)   | 3.3 |
| 2 | datagrams | 22.4 (1.0)  | 545 / 4944 | 78 | 31 (65) | 4.3 |
| 3 | stream    | 25.4 (1.4)  | 336 / 1568 | 42 | 0 (0)   | 3.7 |
| 3 | datagrams | 31.3 (29.4) | 117 / 298  | 7  | 6 (36)  | 0.7 |

What this shows:

- **Link outages dominate, and neither transport survives them.** Round 2's
  datagram run and round 3's stream run each had a stretch where the host
  encoded nothing for a five-second window (host fps 0, up to 54 frames held)
  and the guest showed one picture a second: beta's link stopped carrying
  anything for seconds, as in ADR 0188. Datagrams do not help there, and
  this run cannot say which transport recovers faster from one.
- **Away from the outages, datagrams halve the visible stalls or better.**
  In the two pairs where the datagram run had no outage (rounds 1 and 3), it
  showed 13 and 7 gaps over 100 ms against the stream's 29 and 42, with the
  same picture rate.
- **The frame rate is about 31 a second on both transports**, with the host
  encoding about 31 of its 59-fps target even on a clean link. That ceiling
  comes before the transport (capture or this content on beta), so the
  transport cannot raise it, and "the rate swings" on this pair is mostly the
  outages above.
- **FEC at its 10 % floor does not cover beta's loss bursts.** Round 1 lost
  13 frames while QUIC counted about 1 ‰ of the host's packets lost: the
  losses come in bursts that take more than the three or so parity shards of
  one P-frame's block. Each unrepaired loss cost about four or five unshown
  frames (roughly 150 ms) for the keyframe round trip, which is still shorter
  than the stream's retransmission stalls it replaced, but not free.
- The first smoke run (30 s) also saw the recovery keyframe itself lost
  several times in a row during a 20 % loss burst; keyframes now carry twice
  the path's parity (decision 3).

Not settled by this run, and the next steps if the owner keeps the path:
a burst-sized parity floor (a minimum number of parity shards per block
rather than only a share), recovery without a keyframe (intra refresh or
reference invalidation), and an A/B run on a link without beta's outages.

## A frame cut again when the datagrams shrink under it (2026-12-19)

The first CI run of this ADR on Linux failed
`a_guest_that_offers_gets_the_picture_as_datagrams` with one frame lost on
loopback. Reproduced locally under parallel load (about one run in 400): `noq`
measures a datagram against the smallest MTU of all the connection's paths, and
a path that iroh opens under a live connection — one per extra local address,
so a runner with several interfaces opens them in the first frames — starts
at QUIC's 1200-byte minimum. A frame already cut for 1414-byte datagrams was
refused part way (`TooLarge`, the limit at 1162), the host gave the rest of it
up, and the guest declared it lost. A real session sees the same each time
holepunching opens a path.

The host now cuts the whole frame again for the size the connection takes, up
to three times, and the guest puts a smaller cut of a frame it has not
completed together in place of the first, refusing the first cut's stragglers.
Only a smaller cut may replace one, so a host cannot make its guest start a
frame over for ever. Under the same load: 0 failures in 1280 runs, two of them
re-cuts. A guest from before this change refuses the second cut and loses the
frame, as before.
