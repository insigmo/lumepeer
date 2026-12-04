#!/usr/bin/env bash
# Puts Lumepeer's own relay and license broker on a fresh Debian or Ubuntu
# server in one command (ADR 0177; docs/relay-deployment.md):
#
#     git clone <this repository> lumepeer && cd lumepeer
#     sudo deploy/setup.sh --relay relay.example.com \
#                          --broker license.example.com \
#                          --email admin@example.com
#
# Before running it, point both names' DNS A (and AAAA, if the server has
# IPv6) records at this server. Run again at any time — after `git pull`, say:
# it keeps the broker's keys and database and only rebuilds and restarts.
#
# At the end it prints the three repository variables release builds need.
set -euo pipefail

usage() {
  echo "usage: sudo $0 --relay <relay host> --broker <license host> --email <ACME contact e-mail>" >&2
  exit 2
}

RELAY_HOST=
BROKER_HOST=
ACME_EMAIL=
while [[ $# -gt 0 ]]; do
  case "$1" in
    --relay) RELAY_HOST="${2:-}"; shift 2 ;;
    --broker) BROKER_HOST="${2:-}"; shift 2 ;;
    --email) ACME_EMAIL="${2:-}"; shift 2 ;;
    *) usage ;;
  esac
done

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "${HERE}"

# Re-runs may leave the names out: they are in .env from the first run.
if [[ -f .env ]]; then
  ARGS=("${RELAY_HOST}" "${BROKER_HOST}" "${ACME_EMAIL}")
  # shellcheck disable=SC1091
  source .env
  RELAY_HOST="${ARGS[0]:-${RELAY_HOST:-}}"
  BROKER_HOST="${ARGS[1]:-${BROKER_HOST:-}}"
  ACME_EMAIL="${ARGS[2]:-${ACME_EMAIL:-}}"
fi
[[ -n "${RELAY_HOST}" && -n "${BROKER_HOST}" && -n "${ACME_EMAIL}" ]] || usage
[[ "${RELAY_HOST}" != "${BROKER_HOST}" ]] || { echo "the relay and the broker need two different names" >&2; exit 2; }
host_re='^[A-Za-z0-9]([A-Za-z0-9-]*[A-Za-z0-9])?(\.[A-Za-z0-9]([A-Za-z0-9-]*[A-Za-z0-9])?)+$'
for HOST in "${RELAY_HOST}" "${BROKER_HOST}"; do
  [[ "${HOST}" =~ ${host_re} ]] || { echo "not a DNS name: ${HOST}" >&2; exit 2; }
done
[[ "${ACME_EMAIL}" == *@*.* ]] || { echo "not an e-mail address: ${ACME_EMAIL}" >&2; exit 2; }
if [[ "${EUID}" -ne 0 ]]; then
  echo "run it with sudo: it installs Docker and opens the firewall" >&2
  exit 1
fi

echo "== Docker"
if ! command -v docker >/dev/null || ! docker compose version >/dev/null 2>&1; then
  apt-get update
  apt-get install -y docker.io
  # The Compose plugin is packaged as docker-compose-v2 on Ubuntu and as
  # docker-compose (v2) on Debian 13.
  apt-get install -y docker-compose-v2 || apt-get install -y docker-compose
  systemctl enable --now docker
fi
docker compose version

echo "== Firewall"
if command -v ufw >/dev/null && ufw status | grep -q "Status: active"; then
  ufw allow 80/tcp
  ufw allow 443/tcp
  ufw allow 7842/udp
else
  echo "no active ufw; make sure 80/tcp, 443/tcp and 7842/udp are open in the provider's firewall too"
fi

echo "== Log retention"
# The privacy policy promises server logs are kept no longer than 30 days;
# the containers log to journald, so that is where the limit goes.
mkdir -p /etc/systemd/journald.conf.d
cat > /etc/systemd/journald.conf.d/lumepeer.conf <<'EOF'
# Lumepeer servers (deploy/setup.sh): logs are kept for 30 days at most.
[Journal]
MaxRetentionSec=30day
EOF
systemctl restart systemd-journald

echo "== Configuration"
umask 077
cat > .env <<EOF
RELAY_HOST=${RELAY_HOST}
BROKER_HOST=${BROKER_HOST}
ACME_EMAIL=${ACME_EMAIL}
EOF
sed -e "s/^hostname = .*/hostname = \"${RELAY_HOST}\"/" \
    -e "s/^contact = .*/contact = \"${ACME_EMAIL}\"/" \
    relay.toml > relay.local.toml
chmod 644 relay.local.toml

if [[ ! -s broker.env ]]; then
  echo "building the broker (a few minutes the first time)"
  docker compose build broker
  # The keys are made once and kept: a new signing key would invalidate every
  # token in the field, and every installed copy that carries the old public
  # key would refuse the new ones.
  docker compose run --rm --no-deps -T broker keygen > broker.env.new
  mv broker.env.new broker.env
  chmod 600 broker.env
  echo "new broker keys written to deploy/broker.env — back this file up; it is not in git"
fi

echo "== Start"
docker compose up -d --build

echo "== Check"
# The broker has no health route; any HTTP answer at all through TLS means
# the certificate, the edge, Caddy and the broker are all there.
broker_answers() {
  local code
  code="$(curl -s -o /dev/null -w '%{http_code}' --max-time 5 -X POST \
    -H 'content-type: application/json' -d '{"account_id":"probe"}' \
    "https://${BROKER_HOST}/v1/license/devices" || true)"
  [[ "${code}" =~ ^[1-5][0-9][0-9]$ ]]
}
ok=1
for attempt in $(seq 1 30); do
  if curl -fsS --max-time 5 "https://${RELAY_HOST}/ping" >/dev/null 2>&1 && broker_answers; then
    ok=0
    break
  fi
  echo "waiting for the certificates (${attempt}/30)…"
  sleep 10
done
if [[ "${ok}" -ne 0 ]]; then
  echo "the services did not answer over HTTPS yet; check DNS and the firewall, then:" >&2
  echo "  docker compose -f ${HERE}/docker-compose.yml logs" >&2
  exit 1
fi

PUBLIC_KEY="$(sed -n 's/^LUMEPEER_BROKER_PUBLIC_KEY=//p' broker.env)"
cat <<EOF

Everything answers. In GitHub: repository Settings → Secrets and variables →
Actions → Variables, create these three, and the next release uses them:

  LUMEPEER_RELAY_URL          https://${RELAY_HOST}
  LUMEPEER_BROKER_URL         https://${BROKER_HOST}
  LUMEPEER_BROKER_PUBLIC_KEY  ${PUBLIC_KEY}

Sell a license by hand (prints the Account Key to give the customer):
  docker compose -f ${HERE}/docker-compose.yml exec broker lumepeer-broker grant --plan pro --days 365
End one:
  docker compose -f ${HERE}/docker-compose.yml exec broker lumepeer-broker revoke --account <Account Key>
EOF
