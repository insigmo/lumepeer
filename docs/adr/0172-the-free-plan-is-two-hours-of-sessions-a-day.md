# ADR 0172 — The free plan is two hours of sessions a day

Status: superseded by [ADR 0186](0186-lumepeer-is-free-with-voluntary-donations.md)
Date: 2026-11-29

Amends [ADR 0163](0163-no-license-is-the-free-plan-and-the-app-keeps-its-token-alive.md)
§1 and §2 ("Free … no time limit"). Batch 07 of `docs/release-readiness/`,
part 1 of the owner's monetization decision of 2026-11-08; batch 08 builds on
it.

## Context

ADR 0163 made `Plan::Free` the plan of every install without a license, with
one guest at a time and no time limit. On 2026-11-08 the owner decided that a
device without a license gets **two hours of sessions a day**: any session on
the device counts, whichever side it is on; a warning comes five minutes
before the end and the session ends at the limit; no new session starts until
the next day or a license; the device counts for itself and the day turns at
local midnight. Getting round it by changing the clock or reinstalling is
accepted while there is no server to ask.

`Plan::Trial` still carried a counter of its own in `LicenseGuard`
(`trial_used_secs`, `add_trial_seconds`, `trial_remaining_secs`) for its 30
minutes of cumulative time. Nothing fed it (ADR 0163 §2 put nobody on Trial),
and it did not fit this plan: it lived in memory, was bound to a token and
summed time instead of counting a day.

## Decisions

### 1. Two hours of wall-clock session time per local day

`FREE_DAILY_LIMIT_SECS = 2 h` and `FREE_LIMIT_WARNING_SECS = 5 min`
(`crates/core/src/constants.rs`). The count is wall-clock time during which at
least one session runs on the device: a guest this host admitted and a host
this device watches, a screen, a shell or the file manager alike. Two
sessions at once are counted once. A session waiting out a dropped link, or
still waiting for consent, does not run.

The count is kept per local calendar day (`jiff::Zoned::now`, the system
time zone; chosen over `chrono`, which RustSec flags as unmaintained) and starts over when the date changes. It
only advances while a *counted* session runs (§4).

### 2. The Trial counter is deleted, not reused

`LicenseGuard` loses `trial_used_secs`, `add_trial_seconds`,
`trial_remaining_secs` and the Trial branch of `evaluate`; a Trial token is
now judged like any other by its own expiry. The integration tests that drove
that counter go with it. `TRIAL_SESSION_LIMIT_SECS` stays: the broker still
grants trials with it. `Plan::Trial` stays in the wire format.

### 3. One file per process, read by the others on the machine

`crates/core/src/free_day.rs` is the record: the day (`yyyymmdd`), the seconds
counted that day, and the moment counted up to. `crates/runtime/src/free_usage.rs`
keeps it for one process (`FreeAllowance`): its own file, written through
`<file>.new` and a rename every `FREE_USAGE_COMMIT_SECS` (10 s) while a
counted session runs and when the last one ends, plus the files other
processes on the same machine keep, read and never written. The total is the
process's own seconds plus the others'; the moment each other file counted up
to is a watermark, so a stretch two processes ran at once is counted by
whichever wrote it first. A restart loses at most the last ten seconds. The
clock is injectable (`FreeClock`), which is what the runtime tests move by
hand.

The path reaches the actor through `ActorStores::free_usage`, as every other
store does:

| Process | Own count | Adds in |
|---|---|---|
| Client (all OSes) | profile: `%LOCALAPPDATA%\io.insigmo.lumepeer\free-usage`, `~/Library/Application Support/io.insigmo.lumepeer/free-usage`, `$XDG_DATA_HOME/io.insigmo.lumepeer/free-usage` | Windows: `%ProgramData%\Lumepeer\free-usage` |
| Windows session host (ADR 0169) | `%ProgramData%\Lumepeer\free-usage` | the signed-in person's client file |
| Windows logon host (ADR 0126) | `%ProgramData%\Lumepeer\free-usage` | — |
| Linux/macOS logon host (ADR 0151) | memory, for the life of that screen | — |
| Session-zero host (never shipped) | memory | — |

The machine file sits in the root of `%ProgramData%\Lumepeer`, under
`TREE_SDDL`: `LocalSystem` and administrators write it, every user reads it.
`program_data::free_usage_file()` secures the root and removes a file nobody
there wrote before the first write (ADR 0122). A record is read no further
than 256 bytes: the session host reads a file in the person's own profile,
which they could point anywhere.

### 4. A session is unlimited only by this device's own plan, for now

Each counted session carries `unlimited`: set when the session starts from
the device's plan (anything but `Free` is unlimited), raised for every running
session when `SetPlan` brings a paid plan, never lowered by a plan that drops
(ADR 0163 §4: a lowered plan applies to the next session). Only sessions that
are not unlimited advance the count, are warned and are ended. Batch 08 adds
the second source — the other side holds a license — to the same flag.

### 5. The logon screen shares the count on Windows, not yet elsewhere

On Windows the session host and the logon host keep the same machine file in
turn — they never run at once (ADR 0085 §4 host role) — so signing out to the
logon screen does not reset the day. The client reads that file and so sees
hosting time; the session host reads the client's file and so sees the
person's time as a guest elsewhere. The logon host does not read the client's
file: nobody is signed in, and finding a profile without a token is a guess.

On Linux and macOS the logon host runs as root with nothing on disk
(ADR 0151), and there is no location both it and the owner's client could
write without one trusting a file the other can plant. Its count lasts as long
as that screen. A gap, recorded rather than closed.

### 6. Warning: `LicenseWarn`, in either direction

`MessageKind::LicenseWarn { seconds_left }` existed host→guest and was never
sent. It is now accepted in either direction (`direction() == None`). When
what is left today reaches five minutes, the device sends it once to the far
side of each counted session; the far side keeps a deadline for that session.
Both sides show it: the host's session row (`SessionSnapshot.free_limit`, also
carried over the session host's channel with `#[serde(default)]`) and the
view window (`free_plan_status { peer }`), saying whose day it is. A peer
older than this ignores the message (unknown kinds are logged and dropped).

### 7. At the limit: `CLOSE_FREE_LIMIT = 10`, and nobody dials again

At zero, every counted session ends: a guest-side one the way leaving from the
view window does (no parked window, no reconnect wait), a host-side one
revoked so the close cannot park it. The close is `CLOSE_FREE_LIMIT` (10) with
the reason `FREE_LIMIT`.

The side that receives it ends the session outright: a host does not keep it
for a resume (as for `CLOSE_NORMAL`), a guest does not park its window, start
a reconnect wait, or retry an unanswered connect, and a wait already running
for that host stops. The main window then says the other side's day ended the
session (`peer_ended`).

### 8. While the day is used up, nothing new starts

- **Incoming**: a guest's `Hello` is turned away in the handshake, before
  consent and before any password, with the same close. `refusal_in_close`
  maps it to `NetError::FreeLimit`, a verdict, so the guest neither retries
  nor waits whether the close overtakes `HelloAck` or not; the connect form
  shows `FREE_LIMIT_HOST`.
- **Outgoing**: a dial (the form's, a saved host's, a reconnect wait's) is
  refused before it leaves the machine; the connect form shows `FREE_LIMIT`.

A paid plan is never refused or ended by any of this.

### 9. The UI

- License panel: "Free: 1 h 25 min left today" on the free plan
  (`free_plan_status { peer: null }`, main window).
- Main window banner, not modal: today's time is used up here, or a session
  ended because the other side's was — when it works again (tomorrow) and
  that a license lifts the limit.
- Five-minute warning: a line on the host's session row and a banner in the
  view window, both naming whose day it is.
- Connect form: `FREE_LIMIT` and `FREE_LIMIT_HOST` in words.

`free_plan_status` is the one new command: in `build.rs` `COMMANDS`,
`main.rs`, and `allow-free-plan-status` in `capabilities/main.json`,
`capabilities/view.json` and their `capabilities-pilot` copies. A view window
may ask only about its own session. Nine strings in the 13 locales.

### 10. A shorter day for live tests, in debug builds only

`LUMEPEER_E2E_FREE_LIMIT_SECS` replaces the two hours in a debug build
(`cfg!(debug_assertions)`), so a check on two machines does not take two
hours. A release build never reads it.

## Consequences

- An install without a license now stops after two hours of sessions a day,
  on both sides, with a warning first and a reason after.
- **Before any build ships with a broker, the Windows `LocalSystem` hosts must
  learn the plan.** The plan reaches only the client's own actor (ADR 0163
  §4); the session host and the logon host stay on Free and would end a paid
  owner's hosted sessions at two hours. Today no build has a broker, so every
  device is Free and nothing is ended wrongly. Batch 08 (or the step that
  configures the broker) has to hand the client's plan to those hosts, over
  the session host's channel and into the logon host's store.
- Clock changes, a deleted file or a reinstall give the day back, as the
  owner accepted. A person who can write `%ProgramData%\Lumepeer` is an
  administrator and can do the same.
- The day turns at local midnight on the clock at the time of each tick; a
  time-zone change counts from then on.
- Not verified on a real pair of machines: the runtime tests (warning at
  1 h 55 min, end at 2 h, refusal in both directions until midnight, allowed
  after it, sessions at once counted once, a paid plan never ended) and the
  UI tests are what proves it so far.
