# ADR 0201 — The guest is a crate of its own

Status: accepted
Date: 2026-12-23

Plan batch 11. Builds on [ADR 0200](0200-the-browser-guest-is-iroh-in-wasm.md),
which listed what has to become portable. Batches 12 (Android), 13 (browser)
and 14 (iOS) are built on this.

## Context

The guest's half of a session lived in `crates/runtime`, in the same actor as
the host. That crate captures screens, opens sound devices, injects input and
links encoders, so nothing in it can be compiled for a phone or a page.

What stood in the way, module by module:

| Module the guest needs | What tied it to a desktop |
|---|---|
| `core`: `consent`, `session`, `unattended` | `std::time`, which panics in a browser |
| `core`: everything else | nothing |
| `net`: framing, control, tickets, FEC, picture datagrams, clipboard text | the crate around them |
| `net`: `media` | `lumepeer-media`, for two plain structs, and with it every capture and encoder dependency |
| `net`: `endpoint` | UDP sockets, the DHT, mDNS, the relay measurement, the system keystore |
| `net`: `file_transfer` | staging files on a disk |
| `net`: `dns`, `obfuscate`, `obfuscated_endpoint`, `stun`, `nostr`, `relay`, `rendezvous`, `wake`, `run_as` | sockets, or a process |
| `runtime`: picture receiver, acknowledgements, reception report, round-trip average | the crate around them, and `tokio::spawn` |
| `runtime`: handshake, consent, chat, clipboard, files, resuming | the actor, shared with the host |
| `media`: `playout`, `jitter`, `decode` | sound devices and native decoders |

## Decision

1. **A crate, `crates/guest`, rather than features.** A feature that removes
   the host from `crates/runtime` would have to cut one actor in half with
   `cfg`, and every change to it would have to be built both ways.
2. **`crates/net` and `crates/core` stay whole and compile for every target.**
   What opens a socket, a file or a process is compiled only where there is one
   (`cfg(not(target_family = "wasm"))`), dependencies included. `EncodedFrame`
   and `AudioChunk` moved to `core`; `lumepeer-media` re-exports them.
3. **`lumepeer_guest::session` is the guest for front ends without the desktop
   actor.** `join` returns a `Session` to act through, a stream of events, and
   the picture and the sound still encoded. It covers connecting, consent, the
   device password, input, chat, clipboard text, files, and resuming a session
   after a lost link. Decoding, drawing and playing are the front end's.
4. **One interface for tasks, timers and time.** Tasks and timers come from
   `n0-future`, which is tokio natively and the browser's own in a page. Time
   comes from `lumepeer_core::clock`. Futures handed over by a platform are
   `Pending`: `Send` natively, not in a browser.
5. **The guest's key is behind `identity::IdentityStore`,** which is
   asynchronous because IndexedDB is. The desktop's keystore implements it. The
   browser's, Android's and Apple's belong to batches 13, 12 and 14. A key that
   cannot be stored is an error, not a new identity on every start.
6. **Files are behind `FileSource` and `FileSink`,** since a page has no paths.
   The receiving side checks the hash before a sink is told to keep a file.
7. **A browser reaches a host through a relay only.** `PeerEndpoint::bind_through`
   takes the relays and opens no socket of its own.

The guest still authorizes nothing (§2.3). Every message it sends is checked by
the host exactly as one from the desktop guest.

## The desktop is not moved onto the new session

The desktop's guest shares the parts that measure and rebuild the picture
(`picture`, `reception`), the payload formats and the wire. Its connect and
session logic stays in the actor. The actor does more than the engine: it
alternates between transports, looks hosts up by id, and carries terminals,
tunnels, directories and clipboard files, all of it tied to state it shares with
the host half. Moving it would risk the shipped client for no gain a user sees.

The cost is two implementations of the guest's side of the protocol. They are
held together by tests that run the engine against the real host actor
(`crates/runtime/src/network/tests/guest_session.rs`): consent granted, denied
and revoked, the password, chat, clipboard, files both ways, a dropped link, and
a software-encoded picture.

## What stayed native

- The obfuscated transport, STUN, the DHT, mDNS, the Nostr rendezvous and the
  relay measurement.
- Waking a machine, and running a helper as another user.
- Terminals, tunnels, directories, and the disk staging of received files.
  Clipboard files were on this list; since [ADR 0203](0203-the-browser-viewer-is-the-view-window-on-a-page.md)
  the guest core takes files copied on the host.
- The decoder worker, sound output and the jitter buffer in `crates/media`. A
  browser decodes with WebCodecs; a phone's player is decided in batch 12.

A phone compiles the native parts of `crates/net` as well. Whether it uses them
is for batches 12 and 14.

## Continuous integration

`ci.yml` checks `lumepeer-core`, `lumepeer-net` and `lumepeer-guest` for
`wasm32-unknown-unknown`, `aarch64-linux-android` and `aarch64-apple-ios`. This
compiles; it runs nothing on those targets.

## `libc` is held at 0.2.189

From 0.2.190 `libc` no longer has the `in6_ifreq` that `netdev` 0.46 uses on
iOS, and iroh 1.3 depends on that `netdev`. `netdev` 0.47 fixes it, and also
stops using the SystemConfiguration calls the App Store refuses. It arrives with
a later iroh. Until then `Cargo.lock` keeps the older `libc`; the iOS check
turns red if an update moves it. Batch 14 needs the newer iroh before anything
is submitted to the store.

## Consequences

- A front end for a new platform writes a key store, a file source and sink, a
  decoder and a screen, and nothing of the protocol.
- A change to the guest's side of the protocol has to be made in the actor and
  in the engine. The tests above are what notices a forgotten one.
