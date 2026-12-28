# ADR 0216 — A cut of the bitrate has to help, and H.265 is asked for

Status: accepted; the switch of H.265 taken back a day later by
[ADR 0218](0218-h265-is-given-what-h264-really-spends.md)
Date: 2026-12-27

Amends ADR 0191 (`LinkPressure`) and ADR 0190 (the H.265 switch).

## Context

After the amendment of ADR 0190 and after ADR 0215 a person still reports a much
worse picture and late answers since H.265. There is no log from their computers.

**The bitrate was taken away for waiting it did not cause.** Two nodes on one
machine, software AV1, no packet lost: the bitrate went from 8000 to 300 kbit/s in
twenty seconds and stayed there. The loop waited for acknowledgements 29-55 % of
the time at 8000 kbit/s and as much at 300, because the guest took about 150 ms
over each frame whatever its size. Everything sent arrived. ADR 0190 noted the
same floor on the real pair, over a link that had carried 31 Mbit/s before.

There the codec matters. The AMD H.264 encoder went out at 1.2 to 1.6 Mbit/s
under a cap of 0.3; H.265 nearly keeps to it, at 0.4 to 0.5. So the same wrong cap
costs an H.265 picture much more. That this is what the person sees is likely and
not proven.

## Decision

**Four cuts in a row are asked what they gained.** If the bitrate is down to half
or less, the waiting still at three quarters or more of what it was, and four
fifths of what is sent arrive, the waiting is not the bitrate's. What the cuts took
is given back at once (`LinkCause::Futile`). From then on only waiting half as long
again as that counts, 90 % at most. It is forgotten by halves after ten seconds
without it.

**H.265 is off until a person turns it on**, on both computers. The switch in the
settings stays and is kept as `h265-on`; `h265-off` is not read any more. One
updated computer is enough for a pair to be back on what it had before H.265. It
becomes the default again when it was measured to be better on real computers, in
a live session. The channel's word still only turns it off.

## Consequences

A link that is really too narrow is answered as before: a queue shrinks with the
bitrate, and the tests of ADR 0191 against a modelled link hold.

On a thin link H.264 spends about twice the bits of H.265 for the same picture.
