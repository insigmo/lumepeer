# ADR 0179 — 1.0.0 follows the signed installer and the own relay

Status: accepted
Date: 2026-12-03

Batch 09 of `docs/release-readiness/`, item 5.

## Context

The owner decided that 1.0.0 comes after batches 02–08, a signed installer
and an own relay. Batches 02–08 are on master. The other two wait on
purchases (ADR 0176, ADR 0177), after which nobody should have to remember to
dispatch a major release by hand.

## Decision

The `version` job of `release.yml` turns the automatic patch bump into a
major one, once, when all of these hold:

- the latest tag is `0.x.y`;
- the run is the automatic one (a push to master, or a dispatch asking for
  `patch`) on the stable channel;
- the secrets of one Windows signing provider are set (`AZURE_CLIENT_SECRET`
  and `AZURE_SIGNING_PROFILE`, or `ES_PASSWORD` and `ES_TOTP_SECRET`);
- the repository variable `LUMEPEER_RELAY_URL` is set.

Only whether the secrets are non-empty reaches the job's environment, never
their values. The release after that is `1.0.1`, and patches continue from
there. A tag pushed by hand (`v1.0.0`) or a dispatch with `major` still work
as before, for an owner who wants it sooner.

macOS is not a condition: the owner decided macOS sells after a Developer ID,
and Mac builds of 1.x stay test builds until then.

## Consequences

- The first push after the owner sets the last of those secrets and
  variables publishes 1.0.0 with every row signed and the own relay compiled
  in.
- The updater orders 1.0.0 after every 0.0.x, and the MSI upgrade code is
  unchanged, so installed copies update across it like any other release.
