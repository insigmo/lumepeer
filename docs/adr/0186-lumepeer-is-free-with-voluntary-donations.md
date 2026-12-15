# ADR 0186 — Lumepeer is free, with voluntary donations

Status: accepted
Date: 2026-12-15

Supersedes [ADR 0163](0163-no-license-is-the-free-plan-and-the-app-keeps-its-token-alive.md),
[ADR 0172](0172-the-free-plan-is-two-hours-of-sessions-a-day.md),
[ADR 0173](0173-a-paid-license-is-four-node-ids-checked-online-and-shown-to-the-peer.md)
and [ADR 0182](0182-the-owners-computer-is-off-the-free-day-until-release.md),
and the license broker of [ADR 0006](0006-phase-3-broker-decisions.md) and
[ADR 0177](0177-own-relay-and-broker-from-one-command.md). Amends §8.2 and
§12 of the design doc.

## Context

Until now a device without a license had two hours of sessions a day and one
guest at a time, and a paid license, sold through a broker of our own, lifted
that. No broker was ever deployed and no license was ever sold. On 2026-12-15
the owner decided to drop all of it: no limit, nothing paid, and one place in
the app where a person who wants to can donate.

## Decision

1. **No plan.** `Plan`, the license token, the license client, the daily
   counter (`free_usage`) and its file functions are gone, with every IPC
   command, setting and banner they had. Nothing is asked of any server about
   who may use the app.
2. **No limit on guests.** Any number of guests may be in a session at once
   (§8.2 had one, or five on Team). The rule that at most one of them controls
   stays, and so does the bound on terminal sessions
   (`MAX_TERMINAL_SESSIONS`): those protect the person at the host, not a
   price list. The audit event `consent_rejected_guest_limit`, which nothing
   ever recorded, is removed.
3. **The broker is deleted**, not switched off: `services/broker`, its tests,
   its CI step and its half of `deploy/`. `deploy/setup.sh` puts up the relay
   alone, which now owns ports 80 and 443 itself, so the nginx edge and Caddy
   went too. The code is in git history before this ADR.
4. **The wire format does not move.** `LicenseWarn`, `LicenseDeny` and
   `PeerLicense` keep their places in `MessageKind`, because postcard numbers
   the variants and removing one would renumber every message after it. They
   are never sent and are ignored on arrival. `PROTOCOL_MINOR` stays 24.
5. **An older peer still has its limit.** A version up to 0.0.186 closes the
   connection with `CLOSE_FREE_LIMIT` when its own two hours are used up. This
   version recognises that close, does not dial again, and tells the person
   to update Lumepeer on the other computer. It never sends that code itself.
6. **Donations** are two buttons in Settings → About: GitHub Sponsors and Buy
   Me a Coffee. The webview names a page (`donate_open`, one of two fixed
   values) and the core holds the addresses and opens them in the person's
   own browser, so the webview still cannot open an arbitrary URL. Nothing
   about the device goes into the address. If no browser opens, the address is
   shown as text. The app never reminds, counts or asks. `.github/FUNDING.yml`
   puts the same two pages on the repository.
7. **The legal texts say so.** The EULA has no plans, keys or fees and says a
   donation is voluntary and buys nothing; the privacy policy drops the
   license data and describes what a donation platform shows us.

## Consequences

- A device updated to this version is free of the limit on its own side at
  once; a session with an older peer can still end at that peer's limit until
  it updates.
- Files the old versions left behind (the daily counter, a stored token) are
  not read and not cleaned up; they hold nothing secret that still works.
- `LUMEPEER_BROKER_URL` and `LUMEPEER_BROKER_PUBLIC_KEY` in the repository's
  variables, if anybody set them, do nothing now.
- What is left of the conditions for 1.0.0 (ADR 0179) is unchanged: the signed
  Windows installer and the own relay.
- The EULA and privacy policy changed in substance, so the review by a lawyer
  that `docs/release-readiness/OWNER-TODO.md` asks for covers the new text.
