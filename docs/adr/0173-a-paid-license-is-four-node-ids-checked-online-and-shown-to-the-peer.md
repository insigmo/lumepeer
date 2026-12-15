# ADR 0173 — A paid license is four node IDs, checked online and shown to the peer

Status: superseded by [ADR 0186](0186-lumepeer-is-free-with-voluntary-donations.md)
Date: 2026-11-29

Amends [ADR 0006](0006-phase-3-broker-decisions.md) ("Device seats and
conflict resolution", "Token lifetime", "Token identifier fields"),
[ADR 0163](0163-no-license-is-the-free-plan-and-the-app-keeps-its-token-alive.md)
(the client's device id, heartbeat and offline grace) and
[ADR 0172](0172-the-free-plan-is-two-hours-of-sessions-a-day.md)
("Consequences": the session and logon hosts stay on `Free`). Batch 08 of
`docs/release-readiness/`, part 2 of the owner's monetization decision of
2026-11-08.

## Context

The owner decided on 2026-11-08:

- a license is confirmed only online, by the broker;
- it is checked in the background at start and five times a day;
- without the broker it holds for three days after the last good check,
  with a warning, then the device is on the free plan;
- the license's own end is announced 30, 5 and 1 days before, and after it
  the device is on the free plan;
- a license holds at most four devices by node ID; a person may remove one
  and add another, and a fifth is refused;
- a license on either side of a session lifts the free day of ADR 0172 for
  both;
- a paid host has no limit on concurrent guests.

What the code had: a token naming a random 16-byte device id the client
made up and kept in `license/device-id`; seats equal to the plan's
concurrent guests, where one more device displaced the one with the oldest
heartbeat; 24-hour tokens refreshed under 12 hours left; a heartbeat every
180 s; an offline grace of 7 days for Pro and 3 for Team; one guest at a
time on Pro; and no way for a host to learn that its guest had paid. No
broker was ever deployed and no release build names one, so no token was
ever issued and the format could change without carrying anything over.

## Decisions

### 1. The device is its node ID (token v2)

`TOKEN_VERSION = 2`. The token's device field is now `node_id: [u8; 32]`,
the device's iroh endpoint key, and the token also carries
`license_expires_at`, the license's own end (task 3.3). `TOKEN_LEN` grows
accordingly; a v1 token is refused as malformed. The `license/device-id`
file is gone.

The node ID was chosen over a random id for two reasons. A peer already
authenticates it: the QUIC handshake proves the other side holds that key,
so a host can check a guest's token against the identity it is talking to
(§5) without anything new on the wire. And the device can prove it to the
broker by signing, which a random id cannot do.

The broker now stores raw node IDs (lowercase hex in `devices.id`). This
replaces ADR 0006's "hash the client-supplied id" rule for the device
field. It is acceptable because a node ID is a public key that every peer
and relay the device talks to already sees, so it is not a secret the
broker could leak. `license_id` stays hashed as before.

### 2. Every broker request about a device is signed by that device

`issue`, `refresh`, `revoke` and the trial heartbeat carry `node_id`,
`timestamp` and `signature`. The signature is the device's node key over
`broker_request_message(path, node_id, timestamp)`, under its own domain
(`lumepeer/license/broker-request/v1`). That domain is separate from the
invite and delegation domains, so one kind of signature can never be
replayed as another.

The broker accepts a timestamp within `LICENSE_REQUEST_MAX_SKEW_SECS`
(5 minutes) of its clock. Otherwise it answers `STALE_REQUEST` or
`BAD_SIGNATURE` (401).

The client treats either of those as "could not check", never as "license
gone". A wrong clock on the device therefore costs the device its grace
time, not its license.

Signing settles task 1.2 ("another node ID with the same token is
refused"). Without the device's private key, nobody can ask for, refresh or
free a seat in that device's name.

An issue retried under the same idempotency key from another device answers
409 `IDEMPOTENCY_CONFLICT` instead of handing over the first device's token.

### 3. Four devices; the fifth is refused; removing one frees its seat

`MAX_DEVICES_PER_LICENSE = 4`, the same for every plan and no longer tied
to concurrent guests. The broker allocates a seat in one conditional
statement: `INSERT … SELECT … WHERE (count of the license's other devices)
< 4 ON CONFLICT DO UPDATE`. Two activations racing for the last seat cannot
both win. A device already on the license only refreshes its row.

The fifth device gets 403 `DEVICE_LIMIT`, and nobody is displaced. The
displacement of ADR 0006 is gone, together with `displaced_at`, for every
plan. Team is not on sale, and no remaining caller needed it.

A seat is freed in one of two ways:

- `revoke`, signed by the device: "Deactivate on this device" in the app.
  It deletes the device's row.
- Two routes for the future website, authorized by the same account key as
  activation: `POST /v1/license/devices` lists a license's devices (node
  ID, first and last seen), and `POST /v1/license/devices/remove` removes
  one by node ID.

A removed device's next refresh answers 404 `UNKNOWN_DEVICE`, and it falls
to the free plan.

In the app, `DEVICE_LIMIT` becomes the IPC code `LICENSE_DEVICE_LIMIT`. The
license panel then says that the license already has four devices, and that
one must be deactivated on that device to make room.

### 4. Checks, the three-day grace and the end of the license

The client checks once at start, in the background (`license::spawn_checks`
neither delays the start nor holds back the acceptance of sessions). After
that it checks every `LICENSE_CHECK_INTERVAL_SECS` = 24 h / 5. The 180 s
heartbeat of ADR 0163 is gone for paid plans; the trial keeps its own.

Every successful check is a `refresh`. The broker answers with a new token
whose `expires_at = min(now + LICENSE_OFFLINE_GRACE_SECS, license end)`.
`LICENSE_OFFLINE_GRACE_SECS` is 3 days for every paid plan, which replaces
7 days for Pro and 3 for Team.

So the token's life and the grace are one span, and the token cannot expire
before the grace does. Offline, the device keeps the last token until its
`expires_at`. The status then carries `offline_until`, and the panel says
"could not check the license; it works until <date>".

`license_expires_at` in the token tells the client when the license itself
ends. `expiry_warning_due` picks the warning due among
`LICENSE_EXPIRY_WARN_DAYS = [30, 5, 1]`, and the client records the shown
one in `license/expiry-notice` (license end and days). Each warning
therefore appears once per license end, and an extended license starts the
series over.

The main window shows the due warning as a banner until it is dismissed.
The dismissal is kept per warning, so the next one still shows.

After the end, the broker answers `NO_ACTIVE_LICENSE`. The client keeps the
end date in `license/ended`, and the panel says the license ended on that
date and the device is on the free plan.

Tests drive all of this with a mocked clock in `license_client.rs`:

- the grace ends exactly three days after the last good check;
- each warning shows once;
- the end turns the device to Free with `ended_at` set.

### 5. Either side's license lifts the free day, verified offline

A device's **license proof** is its token, optionally followed by a 64-byte
delegation (§6). It reaches the peer as follows:

- **Guest to host:** in the Hello as the feature `license=<hex>`
  (`FEATURE_LICENSE_PREFIX`). Older hosts ignore unknown features.
- **Host to guest:** in a new control message, `MessageKind::PeerLicense`,
  appended at the tail per the append-only rule. A host sends it only to
  guests whose minor version is at least 24 (`PEER_LICENSE_MINOR`). It
  sends it when the guest is accepted, and again whenever its own license
  changes.

The receiver checks the proof without the network (`honour_proof`). It
requires all of the following:

- the broker's signature, with the key built into the release;
- `not_before ≤ now ≤ expires_at`;
- `issued_at` no more than three days ago, so a revoked license cannot be
  replayed forever from an old token;
- a paid plan;
- that the token's node ID is the authenticated node ID of the peer, or
  delegates to it (§6).

A proof that passes sets the "unlimited" mark of ADR 0172 on that session,
on the side that received it. Since each side shows its own license, the
mark ends up on both sides.

A proof that fails changes nothing, and the session runs on the free plan
without any error. The host checks a guest's proof before the free-day
refusal, so a licensed guest is admitted even when the host's own day is
used up.

The peer's proof is never stored or logged. Only the honoured expiry is
kept, in memory, for a connection that is still live. Logs say only whether
a license was honoured.

Tests in `network.rs` cover these cases:

- a licensed guest keeps a free host's session past the day;
- a licensed host does the same for a free guest;
- forged, foreign-node and expired proofs leave the limit in force.

### 6. One machine, one seat: delegation to its own host identities

On Windows the client and the session host have different node IDs (ADR
0169), and the logon host (ADR 0126) runs as yet another process.
Activating each one would spend up to three seats on one machine.

Instead, the client, which holds the token, signs a delegation:
`delegation_message(token_signature, host_node_id)` with its own node key,
under the domain `lumepeer/license/host-delegation/v1`. The session host
shows the token plus that signature. The receiver accepts the proof when
the delegation verifies against the node ID in the token and the host node
ID is the peer it is talking to.

A delegation is no stronger than the token it rides on. It names one host,
dies with the token's three days, and can only be made by the device that
holds the seat.

How each host gets the plan (task 4.6, ADR 0172's open consequence):

- The desktop app learns the session host's node ID from the host panel
  snapshot (`HostSnapshot.node_key`). It asks the actor for a proof for
  that host (`license_proof_for`) and hands it over with the new host
  channel request `Request::License { proof }` (bounded at
  `MAX_LICENSE_PROOF_BYTES`).
- The host keeps the proof in its keystore under `lumepeer.license.proof`
  (`LICENSE_PROOF_ENTRY`). Every actor restores its own plan from that
  entry when it spawns (`restore_license`).
- On Linux and macOS, the logon host clones the owner's keystore, and that
  entry is now on the copied list. It shares the owner's node ID, so it
  needs no delegation. When the proof changes, it is enrolled again.

`ActorPolicy::with_license_key` gives every actor the broker key: client,
session host and logon host.

The actor's plan is the plan the client granted (`SetPlan`). When that is
Free or Trial, it falls back to the plan of its own honoured proof. So a
session host shows its owner's Pro and admits guests past the free day. The
test `a_session_host_runs_on_its_clients_delegated_license` covers this.

### 7. A paid host has no concurrent-guest limit; one control stays

`Plan::max_concurrent_guests` returns `Option<u8>`, and Pro returns `None`.
`MAX_CONCURRENT_GUESTS_PRO` is gone. Free stays at 1; Trial and Team keep
their numbers.

ADR 0131 is untouched: one guest with control at a time, plus terminal-only
sessions. That rule exists because two people's input at once is not
workable, not because of the plan. So a paid host admits any number of
guests, but only one of them controls the screen. The owner is told so.

### 8. Migration

`services/broker/migrations/0003_node_id_devices.sql` empties `devices` and
`issued_tokens` and drops `devices.displaced_at`. Nothing is carried over
because no broker ever ran. A broker deployed after this commit starts
clean.

## Consequences

- No license works until the owner deploys the broker and builds a release
  with `LUMEPEER_BROKER_URL` and its public key (batch 09). Until then every
  install is on the free plan, as before.
- Golden vectors and `protocol_golden.rs` cover the v2 token and
  `PeerLicense`.
- `tests/integration/tests/broker.rs` covers the four seats, the refused
  fifth and the freed seat against a real broker process.
- **Known gap: a free guest whose own day is used up cannot dial a licensed
  host.** The guest refuses to start a session before any handshake, so it
  never sees the host's `PeerLicense`. Closing this needs either a dial that
  goes ahead and waits for the host's proof, or the host's license cached
  per saved host. Neither is in this batch. A licensed guest, the
  technician case the owner sells to first, is not affected.
- A device with a wrong clock (beyond 5 minutes) cannot check its license.
  It runs on its grace and the panel says it could not check. Its peers
  judge its proof by their own clocks.
- The website's device list and removal exist only as broker routes. Until
  the website exists, a seat is freed by deactivating on that device.
