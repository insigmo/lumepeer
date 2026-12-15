#!/usr/bin/env bash
# Puts Lumepeer's own relay on a fresh Debian or Ubuntu server in one command
# (ADR 0177, ADR 0186; docs/relay-deployment.md):
#
#     git clone <this repository> lumepeer && cd lumepeer
#     sudo bash deploy/setup.sh --relay relay.example.com --email admin@example.com
#
# Before running it, point the name's DNS A (and AAAA, if the server has IPv6)
# record at this server. Run again at any time — after `git pull`, say: it
# keeps the certificates and only restarts what changed.
#
# At the end it prints the repository variable release builds need.
set -euo pipefail

usage() {
  echo "usage: sudo bash $0 --relay <relay host> --email <ACME contact e-mail>" >&2
  exit 2
}

RELAY_HOST=
ACME_EMAIL=
while [[ $# -gt 0 ]]; do
  case "$1" in
    --relay) RELAY_HOST="${2:-}"; shift 2 ;;
    --email) ACME_EMAIL="${2:-}"; shift 2 ;;
    *) usage ;;
  esac
done

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "${HERE}"

# Re-runs may leave the names out: they are in .env from the first run.
if [[ -f .env ]]; then
  ARGS=("${RELAY_HOST}" "${ACME_EMAIL}")
  # shellcheck disable=SC1091
  source .env
  RELAY_HOST="${ARGS[0]:-${RELAY_HOST:-}}"
  ACME_EMAIL="${ARGS[1]:-${ACME_EMAIL:-}}"
fi
[[ -n "${RELAY_HOST}" && -n "${ACME_EMAIL}" ]] || usage
host_re='^[A-Za-z0-9]([A-Za-z0-9-]*[A-Za-z0-9])?(\.[A-Za-z0-9]([A-Za-z0-9-]*[A-Za-z0-9])?)+$'
[[ "${RELAY_HOST}" =~ ${host_re} ]] || { echo "not a DNS name: ${RELAY_HOST}" >&2; exit 2; }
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
# the container logs to journald, so that is where the limit goes.
mkdir -p /etc/systemd/journald.conf.d
cat > /etc/systemd/journald.conf.d/lumepeer.conf <<'EOF'
# Lumepeer relay (deploy/setup.sh): logs are kept for 30 days at most.
[Journal]
MaxRetentionSec=30day
EOF
systemctl restart systemd-journald

echo "== Configuration"
umask 077
cat > .env <<EOF
RELAY_HOST=${RELAY_HOST}
ACME_EMAIL=${ACME_EMAIL}
EOF
sed -e "s/^hostname = .*/hostname = \"${RELAY_HOST}\"/" \
    -e "s/^contact = .*/contact = \"${ACME_EMAIL}\"/" \
    relay.toml > relay.local.toml
chmod 644 relay.local.toml

echo "== Start"
# The restart is for a re-run whose relay.local.toml changed: Compose does not
# watch the contents of a mounted file.
docker compose up -d --remove-orphans
docker compose restart iroh-relay

echo "== Check"
ok=1
for attempt in $(seq 1 30); do
  if curl -fsS --max-time 5 "https://${RELAY_HOST}/ping" >/dev/null 2>&1; then
    ok=0
    break
  fi
  echo "waiting for the certificate (${attempt}/30)…"
  sleep 10
done
if [[ "${ok}" -ne 0 ]]; then
  echo "the relay did not answer over HTTPS yet; check DNS and the firewall, then:" >&2
  echo "  docker compose -f ${HERE}/docker-compose.yml logs" >&2
  exit 1
fi

cat <<EOF

The relay answers. In GitHub: repository Settings → Secrets and variables →
Actions → Variables, create this one, and the next release uses it:

  LUMEPEER_RELAY_URL          https://${RELAY_HOST}
EOF
