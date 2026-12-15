# Our own relay (§7; ADR 0177, ADR 0186)

Lumepeer does **not** ship its own relay implementation: iroh already contains
production relay infrastructure (`iroh-relay`), and `deploy/` is the
deployment story for it. One server, one DNS name, one command.

## What it is — and is not

The relay exists for one case: two peers whose hole punching fails (symmetric
NATs, restrictive corporate firewalls) still need a publicly reachable
endpoint to exchange their encrypted QUIC packets through. It adds
**availability, never trust**: every payload between host and guest is
end-to-end encrypted with keys derived from the invite ticket handshake
(§7, §9.1); the relay only ever sees opaque ciphertext. It also answers QUIC
address discovery on udp/7842, which is how a peer learns its public address —
what makes hole punching work and keeps most sessions off the relay
altogether. It has no database and no state beyond live connections.

## Quick start

On a fresh Debian 12/13 or Ubuntu 22.04+ server with a public IPv4 address:

1. Point a DNS name at the server: an A record (and an AAAA record if the
   server has IPv6), e.g. `relay.example.com`. Wait until
   `dig +short relay.example.com` answers with the server's address.
2. Run:

   ```sh
   git clone <this repository> lumepeer && cd lumepeer
   sudo bash deploy/setup.sh --relay relay.example.com --email admin@example.com
   ```

   It installs Docker from the distribution's packages, opens 80/tcp, 443/tcp
   and 7842/udp in `ufw` if it is active, limits the server's logs to 30
   days, writes `deploy/.env` and `deploy/relay.local.toml`, starts the relay
   and waits until it answers over HTTPS.
3. In GitHub, repository **Settings → Secrets and variables → Actions →
   Variables**, create the one it printed:

   | Variable             | Value                       |
   |----------------------|-----------------------------|
   | `LUMEPEER_RELAY_URL` | `https://relay.example.com` |

   The next release compiles it in (`release.yml`; ADR 0177). A variable, not
   a secret: the URL is inside every binary anyway.

If the provider has its own firewall in front of the server (Hetzner, AWS,
DigitalOcean and others do), open the same three ports there.

`deploy/docker-compose.yml` runs one container, `lumepeer-relay`
(`n0computer/iroh-relay`), which gets and renews its own Let's Encrypt
certificate.

## Retention

The privacy policy (`legal/privacy.*.md`, section 8) promises that server logs
are kept no longer than 30 days: nothing writes access logs, the relay logs
only warnings and errors, and journald drops everything older than 30 days
(`/etc/systemd/journald.conf.d/lumepeer.conf`, written by `setup.sh`).

## Pointing a single client at a relay

Release builds carry the relay above. Any client can still be pointed
elsewhere, in this order of precedence: `LUMEPEER_RELAY_URL` in the
environment; `[network] relay_url` in a config file —
`%APPDATA%\io.insigmo.lumepeer\config.toml` on Windows,
`~/Library/Application Support/io.insigmo.lumepeer/config.toml` on macOS,
`$XDG_CONFIG_HOME/io.insigmo.lumepeer/config.toml` on Linux, or
`config/local.toml` in a checkout (ADR 0026); then the relay the build was
given. A build with none of them uses n0's public relay fleet. No secret ever
belongs in a client config: the relay holds no key that can decrypt anything.

## Operating notes

- **Updating**: `git pull && sudo bash deploy/setup.sh` — the name comes from
  `deploy/.env`, the certificates stay in their volume.
- **Capacity**: a relayed session costs roughly its media bitrate
  (`ABR_MAX_BITRATE_KBPS`, currently 12 Mbit/s worst case) in both
  directions on the relay's uplink. One small VPS handles a handful of
  relayed sessions at once; most sessions never relay once punching works.
  Pick a plan by its traffic allowance, not its CPU.
- **Monitoring**: `https://relay.example.com/ping` answers `pong`;
  `docker compose -f deploy/docker-compose.yml ps` shows the relay's health
  check. The relay also serves Prometheus metrics on port 9090 inside its
  container (`enable_metrics`, on by default in iroh-relay 1.x); the compose
  file does not publish that port.
- **Version pinning**: the compose file pins the relay image to the `iroh`
  version of the workspace manifest (`=1.3.0` today). This is not cosmetic —
  the relay protocol changed across the 0.9x → 1.0 line, so a mismatched relay
  does not serve these clients at all. Bump both in one PR, as §5 requires of
  every iroh pin. A restart drops only the sessions currently *relayed*
  through it; those peers re-establish through the reconnect window of §10.
- **Backups**: none needed; the relay keeps nothing worth backing up.
- **Multiple relays**: clients take one relay. For geo redundancy run one
  server per region and build per region, or hand out a config file; no
  clustering exists or is needed.
