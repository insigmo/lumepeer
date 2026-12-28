# ADR 0219 — A new device password gives full control

Status: accepted
Date: 2026-12-28

Amends ADR 0033 §8.2 (the role an unattended admission starts at). Settles what
ADR 0217 left to the owner.

## Context

A device password let a guest in to view only until somebody found "Access level"
in the access settings. People set such a password to work on the computer from
elsewhere, so the first thing they met was a computer that did not obey. The owner
met it from the phone and asked for full control from the start.

## Decision

A device password set where there was none grants full control.

- The role is written beside the password, so what was granted can be read back.
- A password already there keeps what it grants. One with no role beside it was
  set when that meant view-only, and stays view-only through the update and
  through a change of the password.
- A role chosen before the password is the one the password grants.
- A role that cannot be read still means view-only.
- Turning unattended access off drops the role with the password, as before.

## Consequences

- Whoever has a new password, and a device this computer trusts, controls the
  computer. Before, they saw it. The password still opens nothing for a device
  that is not trusted, failed guesses still lock it, and the one-time code can
  still be asked for.
- Full control carries the independent grants of ADR 0054 with it.
- Computers set up before this do not change. Their owners raise the access level
  by hand, or turn unattended access off and on.

## Not chosen

- **Widening the passwords already set.** Their owners were given view-only and
  may be relying on it.
