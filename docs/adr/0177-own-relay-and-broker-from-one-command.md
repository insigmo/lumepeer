# ADR 0177 — Our own relay and license broker from one command

Status: accepted for the relay; the broker superseded by [ADR 0186](0186-lumepeer-is-free-with-voluntary-donations.md)
Date: 2026-12-03

Batch 09 of `docs/release-readiness/`, items 4 and 6 (own relay; licence
server), and the retention promises of the privacy policy (ADR 0175).

## Context

The owner decided on 2026-11-08 to run an own relay instead of n0's public
fleet, and a licence server later. Both need a server and a domain only the
owner can rent. Everything else was missing too:

- a release build could only be pointed at a relay by a config file next to
  the executable or by the user; nothing compiled one in;
- `deploy/` ran the relay alone, on ports 80 and 443 of its own, so the
  broker could not share the machine;
- the broker had no way to create a license except a signed payment webhook,
  and there is no payment provider yet;
- nothing deleted anything from the broker's database, although the privacy
  policy promises licence data goes twelve months after a licence ends, and
  server logs after thirty days;
- `docs/relay-deployment.md` told operators to enable metrics with a
  `--metrics` flag the 1.0 relay binary does not have.

## Decisions

### 1. The build carries the relay and the broker

`crates/net` reads `LUMEPEER_DEFAULT_RELAY_URL` at compile time
(`built_in_relay`). It stands last in the order `with_relay` already had:
`LUMEPEER_RELAY_URL`, then `[network].relay_url`, then the build's relay,
then n0's fleet. So a user or a support case can still point a client
elsewhere, and a build without it behaves as before. The licence client
already read `LUMEPEER_BROKER_URL` and `LUMEPEER_BROKER_PUBLIC_KEY` at
compile time (ADR 0163).

`release.yml` passes the repository *variables* `LUMEPEER_RELAY_URL`,
`LUMEPEER_BROKER_URL` and `LUMEPEER_BROKER_PUBLIC_KEY` into the build. They are
variables, not secrets: the public key is public and the URLs end up in every
binary.

With the own relay configured, n0's relays are not used at all (a configured
relay is the only entry of `RelayMode::custom`), which is what the privacy
policy says of official builds.

### 2. One server, two names, routed without decrypting

`deploy/docker-compose.yml` runs the relay, the broker, Caddy in front of the
broker, and stock nginx as the edge. Both services need 443 (and the relay 80
for its captive-portal probe), so the edge owns those ports and routes by
name — 443 by the SNI of the ClientHello (`ssl_preread`), 80 by Host — and
passes TLS through unopened. The relay and Caddy each run their own Let's
Encrypt; TLS-ALPN-01 and HTTP-01 both reach the right one through the edge.
UDP 7842 (QUIC address discovery) goes to the relay directly.

The broker image builds from the checkout (`services/broker/Dockerfile`), so
the server needs no registry and no credentials.

`deploy/setup.sh --relay … --broker … --email …` does the rest on a fresh
Debian or Ubuntu server: Docker from the distribution's packages, `ufw`
rules, the journald limit, `.env`, `relay.local.toml`, the broker's keys
(once; re-runs keep them), start, a check that both names answer over HTTPS,
and the three repository variables to set.

### 3. Licences can be sold by hand

`lumepeer-broker` gains subcommands next to serving:

- `keygen` prints a fresh signing key, a webhook secret and the public key;
- `grant [--plan pro|team] [--days N] [--account KEY]` creates a licence and
  prints the Account Key (128 random bits, base32 in groups of four);
- `revoke --account KEY` ends an account's licences now;
- `sweep` runs the retention sweep once.

`grant` and `revoke` go through `db::apply_webhook` with provider `admin`, the
same transaction a payment event uses, so a hand-made licence is
indistinguishable from a paid one and the other-account check still holds.

### 4. Retention is enforced, not promised

The serving broker runs `db::sweep` at start and hourly. It deletes licences
that ended (expired, or revoked — whichever came first) more than 365 days
ago, with their devices and issued tokens (foreign-key cascade); accounts
left without a licence after the same period; and the idempotency and
webhook-replay bookkeeping after 30 days, which is far past both the retry
window and the 5 minute webhook window.

Logs: no container writes an access log; the relay runs at `RUST_LOG=warn`
and the edge logs only critical errors, so no user's address is logged as a
matter of routine; containers log to journald, and `setup.sh` sets
`MaxRetentionSec=30day`.

## Consequences

- The owner rents a server, points two DNS names at it, runs one command and
  sets three repository variables. `docs/release-readiness/OWNER-TODO.md`
  lists exactly that.
- Until then every build keeps n0's relays and has licensing switched off.
- The journald limit applies to the whole server; it is meant to run only
  this.
- Each relayed connection reaches the relay from the edge's address, not the
  client's; the relay never needed it (QUIC address discovery is UDP and
  direct).

## Verification

Broker unit tests: the command line, `keygen` key pairs, Account Key format,
a hand grant and the sweep's boundaries (a day before and after twelve
months; revocation counts from its date; a live licence is kept however
old). Integration test `a_license_granted_on_the_command_line_activates_in_the_app`
runs the real binary's `grant` and activates the printed key with the app's
licence client. Locally with Docker: the broker image builds, `keygen` and
`grant` run in it, and the edge's rendered configuration passes `nginx -t`.
Nothing was run on a public server with real certificates; the release
checklist's live-pair check of the relay path (ADR 0020) still applies after
the owner's deployment.
