# ADR 0215 — Input leaves in the order it happened

Status: accepted
Date: 2026-12-27

## Context

The view window called one Tauri command per input event and did not wait for the
answer. Each command is a task of its own on the Rust side, so two under way at
once could reach the actor in either order. A press ahead of its move clicked
where the pointer had been. A release ahead of its press left the button held
down on the host, and the click after it did nothing.

Measured between two nodes on one Linux machine, with 100 quick clicks in a row,
each at another place than the last: of 400 clicks 2 did not arrive, and 4 of the
200 that could be checked for it landed in the wrong place. A busy computer makes
it likelier.

## Decision

**One input command at a time.** `InputOrder` (`apps/desktop/src/input-order.ts`)
sends the next one when the one before it was answered. The answer comes from this
computer's own actor and not from the host, so the network adds no wait.

**A move that waits gives way to a newer one**, but never across a click or a
wheel: those still happen where the pointer was.

**A refusal does not stop what follows.** That may be the release of a button.

## Consequences

The order is fixed where the window hands input over. What comes after it, the
actor's queue and the control stream, already kept it. The same 400 clicks now all
arrive, each in its place.
