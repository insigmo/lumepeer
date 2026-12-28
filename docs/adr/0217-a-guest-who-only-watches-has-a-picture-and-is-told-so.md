# ADR 0217 — A guest who only watches has a picture, and is told that it only watches

Status: accepted
Date: 2026-12-28

Amends ADR 0123 (a display may go off under a guest who only watches), ADR 0056
and ADR 0104 (which desktop is the secure one), ADR 0063 (nothing is said without
a picture) and ADR 0214 (the note of a phone that does not obey). Gives the phone
application what ADR 0016, 0044 and 0094 gave the desktop.

## Context

The owner, on the Android application and a computer with a device password: "I
cannot control it, I see no picture when there is a UAC window, there is no
checkbox to remember the password, and it is less convenient than on a computer."

The logs of that computer had four causes in them.

**The password let the phone in to view only.** That is what a device password
does until the owner of the computer says otherwise. The phone said nothing of
it: taps simply did nothing. Only a phone as the host had a note for that.

**What looked like UAC was a display that had gone off.** Each time the host said
`SecureDesktopActive`, the desktop with the input was `Default`, and the times
match the display's to the second: off at 11:19:44 (Kernel-Power 566, reason 12,
idle), refused from the next connection on, on at 11:21:49 (reason 32, input),
picture at 11:21:50. `DuplicateOutput` answers `E_ACCESSDENIED` for a desktop
whose display is off, as it does behind a UAC prompt. ADR 0123 left the display
to go off under a guest who only watches, "it wakes nothing": such a guest had no
way to get the picture back at all.

**A real UAC prompt was never shown either.** On Windows 11 26H2 (26300) its
desktop is not `Winlogon` but one named by a new GUID each time. The worker opened
`Winlogon` by name and was refused the pixels of a desktop that is not in front:
74 of 74 times since October. Input was not affected, for ADR 0104 already asks
which desktop has it.

**The phone knew one invite.** No list, no names, and the password typed at every
connection, three times within the hour of that log.

## Decision

**While a picture is being sent, the display stays on.** The host holds a
display-required power request as long as it has a media session. A shell or a file
manager holds none. When the last picture ends, the owner's timeout is back.

**A display that is off is turned on once.** When capture is refused and the
desktop has been idle for `KEEP_AWAKE_MAX_IDLE_MS` or longer, the host moves the
pointer by nothing. A power request keeps a display on but does not turn one on;
that move does. It is asked again with the keep-awake's clock while capture stays
refused, and the idle time makes that once a minute at most. The move is the
host's own and depends on no grant: nothing of the guest's is performed.

**The secure desktop is the one that has the input and is not `Default`.** The
worker opens that one, whatever its name. With `Default` in front there is nothing
to capture, and it says so without trying. `Winlogon` by name remains for a system
that does not say which desktop has the input.

**A guest who may only watch is told, whatever the host is.** The note over a
computer's picture names the way to the setting on that computer, in the words its
settings have. It goes after ten seconds and comes back at a press on the picture.
It is not shown while a lost link is being made again.

**Three seconds without a picture are said.** ADR 0063 took the banner away
because it flickered between the frames of a secure desktop. Those come twice a
second, so a note after three seconds cannot, and a host that is older than this
or has nothing to show no longer looks broken.

**The phone keeps a list of the computers that let it in,** the last one first,
with name, system, picture and when it was last seen. A tap connects. It lives in
the page's storage, where the last invite was before. A computer is known by its
key, so a new invite takes the place of the old one.

**A password is kept if the person asks,** once the host has taken it, sealed by
Android's keystore like the phone's own key, or in the keychain of an iPhone. The
page never sees it again: Rust answers the host's question itself. It is forgotten
when the host says it is wrong, and with the computer it belongs to. A host that
wants a one-time code too is still answered by the person.

## Consequences

- A computer's display is lit for as long as somebody watches it. That is what a
  guest with control already had.
- On `beta` the input that ends an idle spell can take the network with it
  (ADR 0123). A guest who connects while its display is off now causes that by
  watching, where before it had no picture and nothing to lose.
- A computer that is locked and dark is woken only as far as its `Default` desktop
  takes the move. The sign-in screen is the business of ADR 0126.
- The browser viewer has the note and the banner, but no list and no kept password:
  it has no place for a secret.

## Not chosen

- **Full control as what a new password gives.** It would have spared the owner
  this report, and it widens what every password on every computer means. That is
  for the owner to decide, not for a fix. The owner decided the same day: ADR 0219.
- **A separate word for "the display is off" in the protocol.** The host mends it
  within two seconds, and older guests could not read it.

## Verified

2026-12-28, on Windows 11 26300:

- With the display off: a display-required request left it off, a move by nothing
  turned it on at once. With the request held, the display was still on after 455 s
  without input, at a timeout of 180 s.
- The runtime as a host of this computer's real screen, its display off for 22
  minutes, and a guest let in to view only: refused, woken in the same millisecond,
  the first picture 2.7 s later.
- The phone application in a window on Windows against a host with a device
  password (`apps/mobile/e2e-password.mjs`): the computer in the list under its
  name, a wrong password refused and not kept, the right one kept, no question the
  third time, the note of a computer that only shows itself, and the password gone
  with the computer.
- The same on an Android 16 emulator, the password sealed by its keystore and nothing
  left of it once the computer was removed.
- Not yet: a UAC prompt of 26H2 seen through the new worker, which needs the
  service installed; the keystore of a real phone; the keychain of an iPhone.
