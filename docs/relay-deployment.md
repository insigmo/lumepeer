# Our own servers: the relay and the license broker (§7, §12; ADR 0177)

Lumepeer does **not** ship its own relay implementation: iroh already contains
production relay infrastructure (`iroh-relay`), and `deploy/` is the
deployment story for it. The license broker (`services/broker`) runs next to
it on the same machine. One server, two DNS names, one command.

## What each one is — and is not

- **The relay** exists for one case: two peers whose hole punching fails
  (symmetric NATs, restrictive corporate firewalls) still need a publicly
  reachable endpoint to exchange their encrypted QUIC packets through. It
  adds **availability, never trust**: every payload between host and guest is
  end-to-end encrypted with keys derived from the invite ticket handshake
  (§7, §9.1); the relay only ever sees opaque ciphertext. It also answers QUIC
  address discovery on udp/7842, which is how a peer learns its public
  address — what makes hole punching work and keeps most sessions off the
  relay altogether. It has no database and no state beyond live connections.
- **The broker** holds the licenses: accounts (an Account Key, no name, no
  e-mail), licenses and the node IDs of up to four devices each, and signs
  the tokens the app checks (ADR 0163, ADR 0173). It never sees a session.
  Losing it never gives anybody access to a computer; it only stops paid
  features from being activated or refreshed (§12.4).

## Quick start

On a fresh Debian 12/13 or Ubuntu 22.04+ server with a public IPv4 address:

1. Point two DNS names at the server: an A record (and an AAAA record if the
   server has IPv6) for each, e.g. `relay.example.com` and
   `license.example.com`. Wait until `dig +short relay.example.com` answers
   with the server's address.
2. Run:

   ```sh
   git clone <this repository> lumepeer && cd lumepeer
   sudo deploy/setup.sh --relay relay.example.com \
                        --broker license.example.com \
                        --email admin@example.com
   ```

   It installs Docker from the distribution's packages, opens 80/tcp, 443/tcp
   and 7842/udp in `ufw` if it is active, limits the server's logs to 30
   days, writes `deploy/.env` and `deploy/relay.local.toml`, generates the
   broker's keys into `deploy/broker.env` (once — re-runs keep them), builds
   and starts everything, waits until both names answer over HTTPS, and
   prints three values.
3. In GitHub, repository **Settings → Secrets and variables → Actions →
   Variables**, create the three it printed:

   | Variable                     | Value                               |
   |------------------------------|-------------------------------------|
   | `LUMEPEER_RELAY_URL`         | `https://relay.example.com`         |
   | `LUMEPEER_BROKER_URL`        | `https://license.example.com`       |
   | `LUMEPEER_BROKER_PUBLIC_KEY` | 64 hex characters from `broker.env` |

   The next release compiles them in (`release.yml`; ADR 0177). Variables,
   not secrets: the public key is public and the URLs are inside every
   binary anyway.
4. **Back up `deploy/broker.env`** somewhere safe. It holds the token signing
   key: lose it and every license must be re-activated by a build that knows
   the new key; leak it and anybody can mint licenses.

If the provider has its own firewall in front of the server (Hetzner, AWS,
DigitalOcean and others do), open the same three ports there.

## How the pieces fit

`deploy/docker-compose.yml` runs four containers:

| Container        | Listens on (public)      | What it does                                                       |
|------------------|--------------------------|--------------------------------------------------------------------|
| `lumepeer-edge`  | 80/tcp, 443/tcp          | stock nginx: routes 443 by TLS server name, 80 by Host; never decrypts |
| `lumepeer-relay` | 7842/udp                 | `n0computer/iroh-relay`, its own Let's Encrypt certificate          |
| `lumepeer-caddy` | —                        | TLS for the broker, its own Let's Encrypt certificate               |
| `lumepeer-broker`| —                        | `services/broker`, built from this checkout; SQLite in a volume     |

The relay and Caddy each obtain their certificate themselves; the edge passes
the TLS connection through unopened, so Let's Encrypt's TLS-ALPN-01 and
HTTP-01 challenges reach the right one.

## Selling a license before there is a shop

```sh
docker compose -f deploy/docker-compose.yml exec broker lumepeer-broker grant --plan pro --days 365
# -> e.g. Q3ZT-7KDM-…  (the Account Key; give it to the customer)
docker compose -f deploy/docker-compose.yml exec broker lumepeer-broker revoke --account Q3ZT-7KDM-…
```

The customer pastes it as the license key in Settings → About → License
(the EULA calls it the Account Key). `grant` takes
`--plan pro|team`, `--days N` and `--account KEY` (to extend an existing
account). A payment provider later sends the same changes as signed webhooks
to `POST /v1/webhook/payment` (`services/broker/src/routes/webhook.rs`) with
`LUMEPEER_BROKER_WEBHOOK_SECRET` from `broker.env`.

## Retention

The privacy policy (`legal/privacy.*.md`, section 8) promises three things
the servers keep by themselves:

- the broker deletes a license, its devices and their tokens twelve months
  after it expired or was revoked, and an account with nothing left on it —
  an hourly sweep (`db::sweep`; `lumepeer-broker sweep` runs it by hand);
- a device removed from a license is deleted at once (it always was);
- logs: nothing writes access logs, the relay and the edge log only warnings
  and errors, and journald drops everything older than 30 days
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

- **Updating**: `git pull && sudo deploy/setup.sh` — the names come from
  `deploy/.env`, the keys stay.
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
- **Backups**: `deploy/broker.env` and the `deploy_broker-data` volume
  (`docker run --rm -v deploy_broker-data:/d -v "$PWD":/b debian tar czf
  /b/broker-data.tgz -C /d .`). The relay keeps nothing worth backing up.
- **Multiple relays**: clients take one relay. For geo redundancy run one
  server per region and build per region, or hand out a config file; no
  clustering exists or is needed.
