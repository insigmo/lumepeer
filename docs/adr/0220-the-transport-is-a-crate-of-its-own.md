# ADR 0220 — The transport is a crate of its own: knocknock

Status: accepted
Date: 2027-01-02

Step 2 of `docs/knocknock-extraction-plan.md`. The owner decided on 2027-01-01
that the transport is published: a public repository, MIT.

## Context

Below Lumepeer's session protocol sits a transport that has nothing of remote
desktop in it: endpoints over iroh, signed invites, the rendezvous that finds a
host again (ADR 0113, 0116), the obfuscated direct QUIC path (ADR 0051), video
datagrams with forward error correction (ADR 0189) and a keystore. Other
products can use it. Lumepeer stays proprietary.

Installed builds connect with, and read secrets filed under, exactly what is on
the wire and on disk today. `crates/net/golden/wire.json` records it and was
written before any code moved.

## Decision

Two crates.

- `crates/knocknock` holds `constants`, `dns`, `endpoint`, `fec`, `keystore`,
  `lan`, `loss_tolerant`, `nostr`, `obfuscate`, `obfuscated_endpoint`,
  `peer_connection`, `relay`, `rendezvous`, `settings`, `signed_ticket`, `stun`,
  `transport_error` and `video_datagram`, and the probes `stun_probe` and
  `relay_budget_probe`.
- `lumepeer-net` keeps what is Lumepeer's: `app`, `connection`, `error`,
  `file_transfer`, `framing`, `media`, `reconnect`, `run_as`, `terminal`,
  `ticket`, `tunnel` and `wake`, and the probes `wan_probe` and
  `obfuscated_wan_probe`. It re-exports the moved modules under the names they
  had, so nothing above it changes.

What one product chooses for itself comes in as `AppSettings`: ALPNs, key
contexts, keystore names, the signalling event kind. It has **no default**. Each
of these values goes on the wire or on disk, so two products that silently
shared one would accept each other's connections, derive each other's keys or
overwrite each other's secrets. Lumepeer's are `lumepeer_net::app::LUMEPEER`.
For the same reason the crate reads no environment and no build-time variable:
a relay is passed in by the caller.

`knocknock` is MIT and depends on no Lumepeer crate. Its manifest inherits
nothing from the workspace, so it builds in a repository of its own as it is.
It pins iroh and what is built on it to exact versions and re-exports iroh as
`knocknock::iroh`; the `iroh-base` of `lumepeer-core` has to be the same
version.

The transport authenticates peers and authorizes nothing. Every authorization
decision stays in `lumepeer-core`.

## Considered

- One crate, published as a filtered copy: two copies of one protocol drift, and
  nothing would say which one installed builds match.
- Settings with a default: the default is what a second product would ship.
- Moving the invite wrapper and the control connection too: they carry
  Lumepeer's roles and protocol messages. The signed core of a ticket moved, as
  `Ticket<P>` with the product's payload.

## Consequences

- The wire and disk formats are now the business of two crates. `lumepeer-net`
  keeps its frozen tests, which go through the public API, so a change in the
  transport that moves a format fails them, also once the crate comes from
  another repository. `knocknock` keeps its own copy of the golden file and of
  its checker; a test holds the two identical while both live here.
- The published golden file carries Lumepeer's ALPNs, key contexts and keystore
  names. None of them is a secret — every installed build contains them.
- The frame size and the QUIC keepalive and idle timeout exist in
  `knocknock::constants` and in `lumepeer_core::constants`; a test of
  `lumepeer-net` holds them equal.
- CI that picks its work by path or package names `knocknock` beside
  `lumepeer-net`.
- Next: the move to its own repository with its history, CI and a tag there, and
  then `lumepeer-net` takes the crate as a git dependency and this copy goes.
