# ADR 0212 — A phone is a host

Status: accepted
Date: 2026-12-25

Amends ADR 0202 (the phone application), which said a phone has nothing of a
host, and withdraws the hold on `docs/gap-tasks/30-mobile-host.md`, both at the
owner's request. Android only: Apple lets no application touch another one.

## Context

The owner wants to see and use an Android phone from a computer. Android has
what that takes, each part behind a question the person answers in the system's
own words: the screen through `MediaProjection`, asked for every time, and
touching other applications through an accessibility service, switched on once in
the settings.

## Decision

**The host is the computer's own.** `lumepeer-runtime` compiles for Android and
runs inside `apps/mobile`, so invites, consent, the direct transport and the
encode loop are the ones every other host has, and any guest can connect. Its
clipboard library is left out there; everything else was already behind a trait
or a `cfg`. It binds under a key of its own: with the guest's, the two endpoints
of one application would push each other off the relay.

**The screen is read back and encoded in hardware.** `ScreenService.kt`, a
foreground service, has the system mirror the screen into an image reader that
`capture::android` made, at 1920 pixels on the longer side and in the shape of
the screen. `encode::android_mediacodec` encodes H.264, one picture at a time.
A turn of the phone resizes the mirror. Drawing straight into the encoder would
save two copies and the processor time they take; it needs a frame that has no
pixels, which the loop shared with the other systems has only on Windows and
Linux so far.

**The guest's input is a finger.** `orders.rs` turns events into orders, and
`Touch.kt` performs them:

| Computer | Phone |
|---|---|
| left button, moving while it is down | a finger, down for as long as the button |
| wheel | a finger that scrolls and lifts when the wheel rests |
| right button, Escape | Back |
| middle button, Windows or Command key alone | Home |
| Menu key, Alt+Tab | recent applications |
| typing | text into the focused field |
| Ctrl or Command with a letter | the shortcut |

The guest's toolbar shows Back, Home and Recent apps while it watches a phone.
A gesture in Android is handed over whole, so a finger that is still moving is a
chain of short ones, each continued by the next.

**Text goes to the field and not through a keyboard,** by the connection Android
13 gives an accessibility service. Backspace and the clipboard shortcuts go the
same way: sent as keys they arrived after the text typed behind them. Before
Android 13 a field's whole text is replaced instead, and other keys do nothing.

**The service reads nothing.** It is told of no events and looks at one thing,
the field being typed into.

**Every guest is answered by the person at the phone,** in the application or in
the notification: full control, view only or no. There is no unattended access.
One guest at a time, because the one who has the phone in hand could let the
next one in. While the screen is not shown nobody is let in.

**Full control on a phone is the screen, the finger and the keys.** Files, the
file manager, the terminal, restart, recording and display modes are not in the
grant there. What lies within reach of this process are the application's own
files, its keys included. The guest's copied text arrives on the phone; the
phone's does not leave it, because Android lets nobody in the background read
the clipboard.

## Consequences

- Android 13 and later refuse to switch the service on for an application that
  did not come from a store, until the person allows "restricted settings" on
  the application's page. The page says so and leads there.
- The screen of a banking application, and any other that forbids capture, is
  black for the guest.
- Android ends the mirror when the phone is locked, and with it the session.
- The release APK grows by the host: about 10 MB.
- Building it takes cmake and an NDK that cmake finds, for the sound codec the
  runtime links.

## Not chosen

- **A small host written for the phone.** It would be a second place that decides
  who may do what.
- **Injecting input through `adb` or a system signature.** Neither is there on a
  phone somebody just installed the application on.
- **Sound.** Android can capture it on the same consent. Nobody asked for it, and
  the picture works without.
