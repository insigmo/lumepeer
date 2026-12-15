# ADR 0182 — The owner's computer is off the free day until release

Status: superseded by [ADR 0186](0186-lumepeer-is-free-with-voluntary-donations.md)
Date: 2026-12-08

Amends [ADR 0172](0172-the-free-plan-is-two-hours-of-sessions-a-day.md) §4
and §8 for two node IDs.

## Context

ADR 0172 gives every device without a license two hours of sessions a day.
No build has a broker yet (ADR 0172, Consequences), so every device runs on
the free plan, the owner's own computer included. The owner uses the
product every day and asked that their computer's node ID have unlimited
time.

Since ADR 0169 that computer has two identities, and each process checks
the limit for itself, against a count the machine shares:

- the host identity, held by the service's session host (and the logon
  host): `e56733aecb420d4598b2f73831423032f9e12fd42acaeb3bd92afc264daf9bd5`;
- the client's guest identity (ADR 0169 §3), used to dial the owner's other
  machines: `068f64738408000f6a4ca85bd18f221f39bb98d447564b870875566fbfa1bc78`.

## Decision

1. `lumepeer_core::license::OWNER_UNLIMITED_NODES` lists both IDs. It reaches
   the actor as `ActorPolicy::unlimited_nodes`, which tests replace with keys
   of their own.
2. A process whose own node ID is listed counts no time, never refuses a
   dial or a guest at a used-up day, and tells the UI it is not limited
   (`free_plan_status.limited == false`).
3. A session whose other side is a listed node is unlimited, as if that side
   held a license (ADR 0173). A host whose day is used up still lets it in.
   A guest may dial a listed host whatever is left of its own day.
4. Only time is exempt. The plan stays `Free`, with its one-guest limit.

A node ID is authenticated by the QUIC handshake, so a listed ID cannot be
claimed without its secret key. The list is visible in the source, which is
accepted for a stopgap.

## Removal

This is not a licensing mechanism. It goes before the 1.0.0 release, when
the broker can issue the owner a license instead:

- `docs/release-checklist.md` lists the removal under "Before the first
  signed release".
- The core test `owner_nodes_are_gone_by_one_point_zero` fails every build
  whose version is 1.0.0 or later while the list is not empty. The release
  cannot ship it by mistake.

Removing it means deleting the constant, its decoder and tests in
`crates/core/src/license.rs`, plus the policy field, `time_unlimited` and its
five uses and two tests in `crates/runtime/src/network.rs`.

## Consequences

- The owner's computer is never cut off at two hours, as a host or as a
  guest. Sessions between it and the owner's other machines are not counted
  on those machines either.
- Every v0.0.x release until the removal carries these two IDs.
- If either identity is regenerated (a new guest key, a reinstall that
  loses the host keystore), the list must be updated.
- Proven by the runtime tests `the_owners_guest_lifts_the_hosts_free_day`
  and `the_owners_host_never_counts_its_free_day`, not yet on a real pair.
