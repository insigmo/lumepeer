# ADR 0200 — The browser guest is iroh compiled to WebAssembly

Status: accepted; decided on a prototype measured between two real machines
Date: 2026-12-22

Plan batch 10. The prototype is `tools/browser-spike/`: it stays as an example
and a measuring rig, outside the workspace and every release build.

## Question

What should viewing from a browser (batch 13) be built on?

- **A.** The guest's own transport, iroh, compiled to `wasm32-unknown-unknown`.
  A browser has no UDP, so it reaches the host only through a relay, over a
  WebSocket.
- **B.** The host serves an HTTPS page itself and sends the picture over WebRTC.

## Decision

**A.** The unmodified host accepts a browser as one more guest: the same invite
code, the same consent, the same protocol and the same authorization in
`crates/core`. B is the fallback, for a network where no relay can be reached.

## What the prototype showed

The guest is about 450 lines of Rust and 200 of JavaScript. It links
`lumepeer-core` as it is, and takes `fec.rs` and `video_datagram.rs` out of
`crates/net` with one substitution, `std::time::Instant` for `web_time`.

- iroh 1.3 builds for wasm with `default-features = false` and `tls-ring`
  (`ring` needs clang). The package is 3.4 MB, 1.1 MB compressed.
- The host needs nothing new. ALPNs `rd/control/1` and `rd/media/1` are as they
  were, `Hello` carries the ticket as its proof, and a guest without the
  obfuscated path is an ordinary guest.
- QUIC datagrams pass through the relay, 1414 bytes each, so the picture
  arrives the way ADR 0189 sends it, with parity and acknowledgements.
- Chrome decodes H.264, H.265 and AV1 from the host through WebCodecs, with the
  strings the view window already uses.

### Measured

Host on `beta` (AMD hardware encoder), guests on this PC, both through one
relay running on this PC that `beta` reached over an SSH tunnel; round trip
111 ms. The screen and the pointer were synthetic. "Input" is the time from
sending a pointer move to the arrival of the first picture that knows about it.
Runs of 20 to 30 seconds, one after the other.

| Picture | Guest | Frames/s | kbit/s | Input, p50 / p90 |
|---|---|---|---|---|
| bars, 720p, H.264 | Chrome | 56.3 | 617 | 135 / 167 ms |
| bars, 720p, H.264 | desktop | 60.0 | 645 | 134 / 142 ms |
| noise, 1080p, H.264 | Chrome | 44.3 | 34 811 | 220 / 354 ms |
| noise, 1080p, H.264 | desktop | 36.8 | 28 959 | 222 / 366 ms |
| film-like, 1080p, H.265 | Chrome | 55.7 | 7 447 | 146 / 182 ms |
| film-like, 1080p, H.264 | Chrome | 51.4 | 12 910 | 165 / 264 ms |

The median delay is the desktop guest's. The slowest tenth is some 25 ms worse
in the easy case and no worse in the hard one, which each guest ran only once.
With both ends and the relay on one PC, Chrome added 14 ms to the median.
Decoding took 1 ms at the median; under the heaviest picture its slowest tenth
reached 265 ms.

### Not measured

- A public relay. This PC's network answers for iroh's public relays with a
  filter's address and certificate, so nothing here says how they behave under
  this load.
- A real desktop on `beta`. The prototype has `--screen`, but a process started
  over SSH has no desktop to capture.
- Firefox, Safari, and any phone.
- The desktop guest over a direct path. Everything above is relay against
  relay; a desktop guest normally has a direct path and a browser never does.

## Variant B, estimated only

It would need, beside what exists:

- a certificate the browser trusts: Tailscale's, or a self-signed one accepted
  by hand on every device;
- a port the guest can reach, or a TURN server, which is a relay again;
- an HTTP server and a WebRTC stack in the host. `webrtc-rs` is a full stack
  with its own runtime habits, `str0m` a smaller one that leaves sockets and
  timing to the caller;
- a second path for the picture (RTP instead of our datagrams and parity), for
  congestion control, and for input, each of which has to end at the same
  authorization point.

Its gain is a direct path on a local network. Its cost is a second transport to
keep secure for as long as the product exists.

## Risks of A

- **Everything rides a relay.** The delay includes the detour, and the traffic
  is paid for by whoever runs the relay: 8 to 13 Mbit/s for a film. A public
  page needs a relay of our own (`docs/relay-deployment.md`), and the data saver
  preset (ADR 0196) as the browser's default is worth considering.
- **A filtered network has no relay.** The DNS filter met here blocks all four
  public ones by name. The desktop guest still has its direct path there; a
  browser has nothing. The page has to say so plainly.
- **The page is trusted code.** Whoever serves it can use every session opened
  in it. It has to come from an origin of ours, with a strict content policy and
  no third-party script. The invite goes in the URL's fragment, which is not
  sent to the server.
- **A browser keeps keys to itself** (Ctrl+W, the Windows key), slows timers in
  a hidden tab, and asks before giving out the clipboard.
- **Versions drift.** The guest resolved `noq` 1.7 while the host runs 1.3. They
  understood each other, but the product should pin both.

## What batch 11 has to make portable

1. **Time.** `std::time::Instant::now()` compiles for wasm and panics when
   called. It is in `video_datagram.rs`, and in `consent.rs`, `session.rs` and
   `unattended.rs` of `crates/core`. One clock type for all of them.
2. **From `crates/net`:** `fec.rs`, `video_datagram.rs`, the framing and payload
   formats of `media.rs`, control framing, and parsing of an invite. They depend
   on nothing native, but the crate around them does: UDP sockets, the DHT, the
   system keystore and `lumepeer-media`.
3. **From `crates/runtime`:** the guest's half of the handshake and session, the
   media receiver with its acknowledgements and recovery requests, and
   reconnecting. Today they sit in the same actor as the host.
4. **Tasks and timers:** `spawn` and `sleep` behind one interface. Futures in a
   browser are not `Send`.
5. **The guest's identity:** a store behind a trait. The prototype makes a new
   identity each time, so a host cannot recognise it.
6. **From the frontend:** `view-decoder.ts` can be used in a page as it is.

## Found on the way

The first pictures arrived five seconds late, in the desktop guest as well. The
host opened its sound device on the thread that drives the connection, and with
Windows Audio stopped that call blocks for seconds. Fixed separately; it was a
fault of the product, not of the prototype.
