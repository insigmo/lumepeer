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
A turn of the phone gives the mirror a new surface and then its size: the other way
round Android now and then laid it out for the old surface, and the guest saw a
corner of the screen on black. Drawing straight into the encoder would
save two copies and the processor time they take; it needs a frame that has no
pixels, which the loop shared with the other systems has only on Windows and
Linux so far.

**The guest's input is a finger.** `orders.rs` turns events into orders, and
`Touch.kt` performs them:

| Computer | Phone |
|---|---|
| left button, moving while it is down | a finger, down for as long as the button |
| wheel | a finger that scrolls and lifts when the wheel rests |
| wheel with Alt | two fingers, apart or together |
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
next one in. While the screen is not shown nobody is let in. Whoever is not
answered for a minute is refused, and a yes holds for the showing it was said
in: a guest whose link dropped comes back without a question, but not into the
next showing. Letting another one in ends the session of a guest whose link is
down, which would otherwise keep the one place there is. `door.rs` decides all of
it.

**The question has a notification of its own.** The other one, with "Stop", is
there for as long as the screen is shown. Android 14 lets a person wipe it away;
it then comes back. The question is marked public: Android 15 and later blank all
other notifications while a screen is shown, its buttons included, and whoever
looks at the screen is not in yet.

**Control is given only while something performs it.** With the accessibility
service off a guest that was allowed full control gets the picture and no input,
and is given the input the moment the service is switched on. The guest's side is
told by the grant it always had, so the protocol did not change.

**There are two applications in a release, and the ordinary one has no finger.**
Play Protect refuses to install an APK that declares an accessibility service when
it comes from a browser, a messenger or a file manager. It gives no way past, and
it does not look at who made it: v0.0.209 was refused on the owner's phone as an
update of v0.0.206, which had been installed the same way. So with v0.0.207 to
v0.0.209 nobody there could install the application even to look at a computer.
`Lumepeer_…_arm64.apk` is without the service: it connects to others and shows
this phone to look at. `Lumepeer_…_arm64_control.apk` has it and is installed from
a computer, through `adb`. They are one application under one key, so either is
installed over the other. The page offers full control only where there is
something to perform it.

**Showing ends with the screen.** Android 15 and later end the mirror when the
phone is locked. Before that nothing would, and a guest would look at the last
picture, so the service ends it when the screen turns off. Wiping the application
away ends it too. The guest is told each time.

**The application opens again in a process of its own.** Its process ends with its
window. Android can take the window away and keep the process frozen; the end then
comes when the application is opened again, and took the new window along. A second
window in one process now hands over to `Again.kt`, which stands in another process,
waits until the system says that the old one is gone, and opens the application with
the same link. It never opens anything before that: a first version looked in
`/proc`, where Android hides other processes, and went round in circles.

**The host is told that the phone changed networks,** by the networks themselves:
with a VPN on, "the" network stays the same one when the phone leaves its Wi-Fi.

**A guest next door is told the address next door.** ADR 0208 has a host name its
address on the network it shares with a guest, and took the way out for it. With a
VPN on, that is the tunnel, which nobody else is in. Phones have one on more often
than computers: the owner's filters advertisements that way, and connecting to it
over the same Wi-Fi took 20 seconds to two minutes. Now the address on the Wi-Fi is
named.

**No hardware encoder, no showing.** The phone says so before Android asks for
the screen. Encoding on the processor would make it hot and slow. Android's own
encoders are recognised by their names; a debug build takes them, because an
emulator has no other.

**The invite is a QR code, a link and a code,** as on a computer (ADR 0192), so
another phone can scan it.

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
- A phone has to stay unlocked. It is kept lit while a guest is there, and for
  five minutes without one: that is how long a guest whose link dropped may come
  back. After that it turns itself off as it always does, and showing ends. The
  page says so, before and after.
- The release APK grows by the host: about 10 MB.
- Building it takes cmake and an NDK that cmake finds, for the sound codec the
  runtime links.

## Not chosen

- **A small host written for the phone.** It would be a second place that decides
  who may do what.
- **One APK, and advice to switch Play Protect off for the installation.** It
  protects the person from more than this application.
- **Google Play,** which installs the service without that refusal. The owner has
  no account there (ADR 0202). It would make the second APK unnecessary.
- **Injecting input through `adb` or a system signature.** Neither is there on a
  phone somebody just installed the application on.
- **Sound.** Android can capture it on the same consent. Nobody asked for it, and
  the picture works without.

## Verified

2026-12-25, on a Pixel 9 Pro XL with Android 17, over Wi-Fi without a relay,
from Windows with the scripted guest of `tools/browser-spike` (`rig drive`):

- The picture, 862 by 1920, in the right colours, and through a turn of the phone
  and back. 36 to 38 pictures a second on a full-screen animation: about 8 ms to
  read one, 17 ms to encode it. A still screen costs 1 or 2 a second.
- A tap, a drag, a long press, the wheel both ways, Back, Home and Recent apps.
- Typing in Latin and Russian letters, Backspace on a letter and on an emoji,
  select all, copy, cut and paste, in the order they were typed.
- Letting the guest in from the application and from the notification while
  another application is in front; sending it away; stopping.

The same day and phone, with an application built for release and the same guest:

- The invite read from the QR code on the screen. A guest nobody answered was
  refused after 60 seconds, on both sides. One that knocked while the screen was
  not shown was refused at once.
- "View only": the picture came, a click was not sent. The same with full control
  while the accessibility service was off. When it was switched on the guest got
  the input in the middle of the session.
- "Restricted settings": Android refused the service at first, for an application
  installed through `adb` too, and the owner got past it by what the page says.
- Two fingers made a page larger and smaller. The notification with "Stop" came
  back after it was wiped away.
- The screen turned off by its button: the guest was told at once, and no
  notification was left.
- From Wi-Fi to mobile data and back after 75 seconds: the guest was kept waiting
  with the session, and had the picture 10 seconds after the Wi-Fi was back,
  without a question. The first try found the phone asleep by then, which is why
  it is kept lit for five minutes.
- Ten minutes of a page scrolling over the whole screen, on battery: 14 to 18
  pictures a second, about 105 mAh or 2 to 3 %, and the battery went from 29.3 to
  32.0 °C. That is half of the rate measured above: reading a picture took 20 ms
  and encoding it 28, at low clocks and an almost empty battery. From a click to
  the first changed picture 30 to 90 ms, about 60 in the middle.
- Play Protect refused v0.0.209 and a build of ours, both opened as files. It let
  the ordinary APK of v0.0.213 in: the owner opened it in Files over v0.0.206,
  and what was installed is the file of the release, without the service.
- 2026-12-26, v0.0.213: with the screen shown, the question's notification had the
  guest's name, its text and both buttons, over the page and in the shade, while
  another application's was blank. "Allow view only" pressed in the shade let a
  guest in to look on.
- The same guest, with a VPN on at the phone, was asking after 0.8 seconds. Before
  the address next door was named it took from 20 seconds to 2 minutes.
- The farewell itself ended v0.0.210 to v0.0.214: it made its timeout outside of
  the runtime, so the process was aborted at every end after a showing, and Android
  held that back until the application was opened again. Seen twice on the phone,
  and brought about there by replacing the window: v0.0.213 was aborted and its
  guest went on looking for it. It has a test now.
- The same with both mended, a trial build: the guest's session ended within a
  second, the application was open again after 1.1 seconds, after 0.6 without a
  guest, and a link it was opened with was in its field.
- 2026-12-26, v0.0.216 itself, put by the owner over v0.0.213, with the scripted
  guest looking on. A WhatsApp call came and was answered: the guest had a picture
  all through its 14 seconds, and the showing went on. A Chrome tab in Incognito
  was black to the guest, 47 pictures in a row, and the picture was back with the
  home screen.
- The same, with Wi-Fi off for two minutes and a VPN on: the session went on over
  LTE without a question, and came back to Wi-Fi the same way. The picture stood
  still for 13 to 14 seconds each time.
- A new guest with the phone on LTE only: asking after 1.4 seconds, in after 4.2.
- The application wiped away with a guest there: the guest's session ended at once,
  the notification and the process were gone, nothing crashed, and it opened again
  at the first try.
- Later that day, the same version. A call over the mobile network, made from the
  phone, with the guest looking on: the showing went on, and the guest had a
  picture through all of it.
- LTE without a VPN: the session of the guest went on, with 20 seconds between the
  Wi-Fi going off and the next picture. A new guest was asking after 0.7 seconds
  and in after 3.9.
- The window replaced with a guest there: the guest's session ended at once, and
  the application was open again after 1.3 seconds. Replaced after Android had
  frozen the process by itself, it opened at the first try too. Neither crashed.
- The desktop's own window as the guest (Windows, a debug build): asking after 0.6
  seconds, a picture in the shape of the phone's screen in a window of that shape,
  and a click on a button in it did nothing with view only. When the phone lost its
  Wi-Fi, the session came back into the same window.
- A trial build as the guest and the released application as the host, both on the
  Pixel: the picture was there, encoded and decoded on the phone.
- A trial build that takes the Pixel's own encoder for one in software: "Show this
  phone" said that there is no built-in video encoder, and Android was not asked.

The host refuses the input of a guest that may only look, whatever that guest
sends: a test has one send a pointer move, a click and a key, and none of them is
performed (`a_host_performs_nothing_for_a_guest_that_only_looks`). It was seen
failing with the check of the host taken out.

The same day, on emulators of Android 17 on GitHub's machines (`mobile.yml`), with
a debug build and Android's software encoder. What came of a step was read off the
device through `adb` and off the picture the guest decoded, not from what the
application says. Every check but that of Back was seen failing with its condition
broken.

- A phone and the scripted guest (`e2e-host.mjs`): the system's questions answered
  in its own windows, the invite copied from the page, one guest let in from the
  application and one from the question's notification. The picture has the shape
  of the screen and shows it, through six turns, and once through 24: before the
  mirror was given its surface first, up to four of six turns left it nearly
  black. A tap, typing in Latin and Russian letters, Back, Home and Recent apps.
  With view only the picture goes on and a tap does nothing. "Stop showing" in the
  notification ends the session. A guest nobody answers is refused after a minute.
- A phone watching a phone (`e2e-pair.mjs`): the same application on two
  emulators, joined through a link. The host's screen fills the guest's in its
  shape and turns with it. A finger on it opens what is under it, and Back, Home
  and Recent apps on the toolbar work. "Stop showing" at the host ends it. SELinux
  is permissive on the second emulator, because the policy of that image keeps its
  own video decoder from working.

Not yet:

- That the application opens again after Android itself took its window away: the
  process was frozen by Android, the window was replaced by a command.
- An incoming call of the mobile network with a guest there. The one tried was made
  from the phone; one that came in was WhatsApp's.
- A phone that really has no hardware encoder.
- Android before 13 on a real phone: on an emulator of Android 12 the picture, a
  tap, typing in both alphabets, Back, Home and turning worked, once.
- A phone watching another phone, with real ones. The desktop's window on macOS and
  Linux.
