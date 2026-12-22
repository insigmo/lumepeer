# ADR 0194 — A command line that asks the running application

Status: accepted
Date: 2026-12-22

Builds on [ADR 0122](0122-nothing-below-the-host-and-nobody-but-the-host.md) (a local channel must not
become a way around UAC), [ADR 0169](0169-the-host-is-a-system-process-in-the-session-and-the-client-runs-unelevated.md)
(the application runs unelevated, the machine is hosted by a system process),
[ADR 0192](0192-an-invite-is-also-a-link-and-a-qr-code.md) (the invite link) and
[ADR 0193](0193-a-sleeping-machine-is-woken-from-its-own-network.md) (waking).

## Context

Everything Lumepeer does could only be done with a mouse. A person at a
terminal, a script and an AI agent had no way to ask whether a computer is
reachable, to get an invite or to end a session. The desktop program itself
cannot serve them on Windows: it is built for the windows subsystem and has no
console to print to.

## Decision

**A program of its own, `lumepeer-cli`** (`crates/cli`), shipped beside the
application by every installer. It has no identity, network or stores: it asks
the application that is running and prints the answer. With no application
running it says so and does nothing.

**A new channel.** The two that exist are both the wrong ones. The helper's
pipe admits administrators and `LocalSystem` only (ADR 0122), and the session
host's (ADR 0169 §4) leads into a `LocalSystem` process and can only read and
narrow. The command line talks to the ordinary application of the person who
typed the command:

- On Windows, a pipe named for the account's SID. Its access list has that one
  SID and nothing else, not even administrators; remote clients are rejected.
  The client checks that the pipe's owner is its own account before it sends
  anything, since another account could have created the name first.
- On Linux and macOS, a socket in the application's own data directory,
  `run/cli.sock`, mode 0600 inside a directory of mode 0700.

One connection carries one request and one reply, as length-prefixed JSON of at
most 64 KiB and 1 MiB. An unknown command is answered with `UNSUPPORTED`, so
the two programs may be of different versions while an update runs.

**It can do what the main window can, and less.** The application answers by
calling the window's own commands, with the window as the caller, so a check
added to one of them holds for both. No request lets a guest in, changes a
permission, sets or answers a password, or changes a setting. Those stay with
the person in the window (§2.3, §8). Any program of the same account can use
the channel; it could also press the window's buttons.

`connect` does press Connect, which a link alone never does (ADR 0192). The
difference is who acts: a link comes from anybody's mail, a command is typed.

**Commands.** `status`, `invite [--qr] [--renew]`, `connect <code|link>
[--wait <seconds>]`, `peers`, `wake <name|id> [--no-wait]`, `stop [--quit]`.
A name that two saved computers share is an error, not a guess. A connect
nobody could be reached for is called off when the wait is over; one that waits
for a person goes on in the window.

**`--json`** prints one object. `schema` is 1; a field may be added under the
same number, and the number goes up when a field changes its meaning or goes
away. `crates/cli/src/run_tests.rs` holds every one of these to the letter.

| command   | fields beside `schema`, `ok: true` and `command`                                                                                                                                                              |
|-----------|---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `status`  | `version`, `device` (string or null), `online`, `lan_only`, `hosted_by_service`, `sessions[]`: `id`, `name` (or null), `direction` (`incoming`, `outgoing`), `state` (`pending`, `active`), `path` (`direct`, `lan`, `relay`, `mixed`, `unknown` or null), `rtt_ms` (or null) |
| `invite`  | `code`, `link`, `expires_at` (Unix seconds), with `--qr` also `qr` (text, light modules filled)                                                                                                             |
| `connect` | `phase`: `connected`                                                                                                                                                                                        |
| `peers`   | `peers[]`: `id`, `name`, `os`, `online` (each may be null), `last_seen_at` (Unix seconds), `can_wake`                                                                                                        |
| `wake`    | `id`, `sent`, `online` (null with `--no-wait`)                                                                                                                                                              |
| `stop`    | `sessions` (how many ended), `quitting`                                                                                                                                                                     |

`online` is what the window's "Ready to connect" says: a relay answers, or, in
the LAN and VPN mode, the computer is on a network. Where a network blocks the
relays it stays false, and a direct connection can still work.

A failure is `ok: false` with `error: { code, message }`. The code is for
programs, the message for people.

**Exit codes:** 0 done, 1 something else, 2 the command, the invite or the name
is wrong, 3 not running, 4 refused by this computer or the other, 5 the other
computer cannot be reached, 6 nobody has answered yet or another connect is
still under way.

**On the PATH.** The Linux packages put it in `/usr/bin`. On macOS it is inside
the application, and `install.sh` links it into `/usr/local/bin` where that is
writable, or prints the command that does. On Windows
`lumepeer-service --install`, which every installer run already calls elevated,
appends the install directory to the machine's `PATH`, and the uninstaller's
`--off-path` takes it off. The service does it rather than the installer's
script, because NSIS cuts long strings and would write back a cut `PATH`. It
does so only for a directory inside Program Files: any other could be written
to by an ordinary account, and a directory like that on everybody's `PATH` is a
way to run code as somebody else.

**`SKILL.md`** in the repository's root tells an agent how to install, start,
check and use all this. The Pages site carries a copy.

## Deviations

The plan asked `status` for the computer's own id. It shows the name instead,
the one other computers see. The only id there is is the public key, which §15
keeps out of everything that is shown; the invite carries it for those who are
meant to have it.

## Consequences

- An invite code typed as an argument is in the shell's history, and on Linux
  in the process list while the command runs. It asks for consent like any
  other, and `invite --renew` ends it.
- The MSI calls no uninstall hook, so removing an MSI install leaves a `PATH`
  entry to a directory that is gone. It does no harm.
- Two instances under one account, which only a test build allows, share one
  channel; the first one serves it.
- Path and round trip of an incoming session are not known while the system
  service hosts the machine: the session host does not report them.
