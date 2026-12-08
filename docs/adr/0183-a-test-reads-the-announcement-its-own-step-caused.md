# ADR 0183 — A test reads the announcement its own step caused

Status: accepted
Date: 2026-12-08

Follows [ADR 0180](0180-no-control-message-is-dropped-from-a-live-connection.md) (the
same test, the same platform) and corrects a test that still described
[ADR 0048](0048-a-fifth-independent-grant-for-the-hosts-own-screen.md) as it was before
[ADR 0054](0054-full-control-carries-every-independent-grant.md) amended it.

## Report

`network::tests::display_mode_needs_its_own_grant_and_the_real_list_arrives_once_granted`
timed out again on `ci / build (macos-latest)` in release run 48032234548
(first attempt), after ADR 0180 had widened the control queue to 1024:

```
timed out waiting for the announced display modes; the guest last saw
([DisplayModeInfo { id: 0, width: 1920, height: 1080, refresh_hz: 60 },
  DisplayModeInfo { id: 1, width: 2560, height: 1440, refresh_hz: 144 }], None)
```

The panic is inside the shared poll helper, so the line does not say which of
the test's four waits timed out. The last one (after the grant is switched
off) was the first suspect: a revocation that never arrived.

## Cause

It was the second wait, and the host was right.

The test granted `FullControl` and then expected the guest to still see
`NotGranted`. That was true under ADR 0048 and stopped being true with ADR
0054, which gives `FullControl` every independent grant, `display_mode`
included (`Grants::from_role`). The host has announced the real list to a
full-control guest ever since.

The wait still passed almost every time, because of what it polled for. It
asked the guest's actor, every 25 ms, for its cached list until *some* reason
was set. The guest already held `NotGranted` from the `ViewOnly` announcement
of the step before, so the first poll usually returned at once with that stale
copy — before the guest's actor had handled the `FullControl` announcement
that was already on its way. The next step switched the grant on (a no-op) and
re-announced the list, and the test went on as if all was well.

When the guest's actor handled the new announcement before the test's first
poll reached it, the cache held the real list with no reason, the poll's
condition could never become true again, and it ran out its 20 s. That order
depends only on which of two actors a loaded scheduler runs first, which is
why it showed on the slower macOS runner and almost never elsewhere.

Evidence:

- A local loop of 300 runs, six at a time, reproduced it once: the timing
  prints put the timeout in the second wait, with exactly the message above.
- With a barrier (below) placed in front of the old second wait, so that the
  guest has handled every host message before it is polled, the old assertion
  fails 3 times out of 3 with the CI message. The race had only ever decided
  whether a wrong expectation was checked against a stale value or the real
  one.
- ADR 0180's two failed runs (47182268187, 47186181538) printed no "last saw"
  state, so this ADR cannot say whether they were this race or the dropped
  message ADR 0180 found. The 8-slot drop was real either way: ADR 0180's
  own burst test proved it independently of this test.

No product code changes. The revocation path the report suspected is sound:
`on_set_grant` announces the new state on the same ordered stream, and the
guest's cache takes whatever it is told.

## Decision

### 1. A test of an announcement reads the one its own step caused

`settled_display_modes` sends a chat line from the host and waits until the
guest's transcript holds it. The control stream is reliable and ordered, and
the guest's actor handles inbound messages one at a time in arrival order, so
once the line is there every announcement the host queued before it has been
handled. The list read next is the answer to the step just taken, not a value
left over from an earlier one. A poll for "the cache now looks like X" cannot
tell those apart when an earlier step already left X there.

### 2. The test says what ADR 0054 decided

`ViewOnly` and `ControlLimited` see `NotGranted`; `FullControl` sees the real
list at once; the grant still moves on its own afterwards, off and on, and
each move reaches the guest. The switch, the restore on revocation, the
guest-side refusal of a stale id and the count of capturer calls are checked
as before.

`a_full_control_grant_announces_the_real_display_mode_list` states the
ADR 0054 behaviour on its own: after the barrier, a full-control guest holds
the real list and no reason. Under the old expectation it fails every time.

## Consequences

- The test no longer depends on which actor runs first; its four reads are
  deterministic.
- Other display-mode tests wait for a non-empty list after a `ViewOnly`
  pairing, which a stale `NotGranted` can never satisfy, so they keep the
  plain poll.
- A poll that waits for a cached value to "look right" is only sound when the
  previous step could not already have left that value there. New tests of
  announcement-driven state should read through a barrier like this one.
