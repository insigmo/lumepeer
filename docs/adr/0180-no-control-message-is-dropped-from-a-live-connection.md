# ADR 0180 — No control message is dropped from a live connection

Status: accepted
Date: 2026-12-04

Builds on §9.1 (one reliable, ordered control stream per connection) and
[ADR 0048](0048-a-fifth-independent-grant-for-the-hosts-own-screen.md) (the display-mode list
reaches the guest only by announcement).

## Report

`network::tests::display_mode_needs_its_own_grant_and_the_real_list_arrives_once_granted`
timed out on `ci / build (macos-latest)` in release runs 47182268187 and
47186181538: the guest waited 20 s for a display-mode list that never came.
The same test passed before and after with no runtime change, and never failed
on Windows or Linux.

Every control message the actor sends goes through `send_to`, which puts it on
the connection's outbound channel with `try_send` so that a slow writer never
blocks the actor. That channel held eight messages, and a ninth was dropped
with a warning. Two facts of tokio's scheduler make eight too few:

- the actor's `select!` runs every command and event already waiting before
  it yields, and
- a writer task woken from the actor's own worker goes into that worker's
  LIFO slot, which no other worker steals; it runs only when the actor yields.

So one actor turn can queue a whole burst before any of it is written. A grant
alone is a burst: the device name, the role, the session grants, a media
fault, the monitor list and, last, the display modes. A turn that also handled
anything else for the same peer put the display modes past the eighth slot,
and the guest never heard them. It has no message to ask for them again.

`a_burst_of_control_messages_in_one_actor_turn_is_not_dropped` makes that turn
deterministic: on a current-thread runtime 24 chat commands are queued before
the actor runs once. Before this change the guest received exactly the first
eight.

## Decision

### 1. The queue is a ceiling for a dead stream, not a working buffer

The outbound channel holds `CONTROL_QUEUE_MESSAGES` (1024) messages. tokio
allocates its slots in blocks as they are used, so an ordinary connection pays
for what it queues, not for the ceiling. QUIC already buffers what a slow
network has not carried yet; the channel only fills when the peer's stream has
stopped moving altogether.

### 2. A full queue ends the connection, never one message

When the channel is full anyway, `send_to` closes the QUIC connection with the
new application code `CLOSE_BACKLOG = 11` (reason `BACKLOG`) instead of
dropping the message. A stream with a hole in it is worse than no stream: both
sides treat it as reliable and ordered, and a guest that misses a grant or a
list never asks again. Neither side reads the code specially, so the session
is parked and resumed like one whose link was lost ([ADR 0089](0089-a-dropped-session-resumes-inside-its-window.md), [ADR 0112](0112-a-guest-that-leaves-on-purpose-is-not-waited-for.md)), and
the resumed connection starts with an empty queue and a fresh announcement.

A message for a connection whose writer has already ended is still discarded,
now at debug level: the reader reports `Closed` and nothing more can be said
on that connection.

`a_peer_that_stops_reading_loses_the_connection_not_a_message` holds a guest's
stream open without reading it and checks that the host closes with
`CLOSE_BACKLOG` only after more than `CONTROL_QUEUE_MESSAGES` messages.

## Consequences

- The grant burst, and any other burst of one actor turn, arrives whole on
  every platform and under every scheduling.
- A guest's input events, which also travel on the control stream, are no
  longer dropped when its writer lags: a lost key-up could leave a key held
  down on the host.
- An older peer reads code 11 as an unknown deliberate close. For a running
  session it resumes, as it does for any close that is not `NORMAL`,
  `RESUME_REFUSED`, `RESTARTING` or `FREE_LIMIT`.
