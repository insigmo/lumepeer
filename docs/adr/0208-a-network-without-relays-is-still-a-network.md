# ADR 0208: A network without relays is still a network

Date: 2026-12-25. Status: accepted. Extends ADR 0083, 0127, 0201 and 0202.

## Context

The owner tried the Android application of v0.0.200 on a real phone. Three
things were wrong, and two of them have one cause.

The computer is on a network whose filter answers for every iroh relay with a
certificate of its own. Its sessions run all the same: the desktop dials over the
direct transport (ADR 0052), which meets through the DHT and Nostr relays (ADR
0113, 0116), and has since ADR 0083 tried that one beside iroh's. But:

- The main window said "Not ready to connect" for as long as it was open, and
  every saved host looked offline. "Ready" meant "a relay answered", and the
  check of the saved hosts waits for "ready" (ADR 0127), so it never ran.
- The phone said "connecting" and the computer never heard of it. The guest core
  of ADR 0201 knew only iroh's way to a host, and with no relay between the two
  there was none.

The third was the scanner: pressing "Scan the QR code" ended the application.

## Decision

**A node is ready when a relay answered or when a STUN reflector did.** The
second is all the direct transport needs from a network: UDP goes out and an
answer comes back. It counts only where that transport is on, and not in the
LAN/VPN-only mode. A node that no reflector answers asks again every
`DIRECT_READY_RETRY_SECS`.

**The guest core dials both ways at once and keeps the first that answers.**
`Join` takes `direct`, the guest's key and its rendezvous. An invite that carries
the direct transport's address gets a second route, `first_answer` runs the two
handshakes side by side, and only the winner is sent a `Hello`; the host never
shows a connection without one (ADR 0127). Every later channel takes the route
of its control channel. The desktop tries the ways one after another instead,
because it remembers which one worked for this host. A phone remembers nothing,
and whoever holds it is waiting.

A browser has no sockets and keeps the one way.

**A guest behind the host's own router is told the address inside.** With
v0.0.201 the owner's phone still did not connect. It was on the computer's own
Wi-Fi: its knock came from the host's public address, the host answered with that
address, and the router does not lead it back inside. The invite was an old one,
whose addresses on the network had gone with an earlier run. The host now answers
such a knock with where its socket is on their common network. Every second
answer still names the public address, because a provider may have two homes
behind one. Only the host decides this, so guests released before it profit too.

**The Android application asks to be let onto the local network.** Android 17
throws away what an application built for it sends to a private address until the
person has allowed `ACCESS_LOCAL_NETWORK`, and tells nobody. The owner's phone was
told the address inside, dialed it and heard nothing, while the same phone's shell
exchanged packets with the computer. The question comes with the first
connection. Whoever says no can still connect over the internet. The emulator of
`mobile.yml` runs Android 17, because no version before it shows this.

**The obfuscated socket takes apart what the kernel glued together.** Linux and
Android hand a burst of datagrams over as one read (GRO), and `noq` turns that on
for every socket it wraps. `ObfuscatedSocket` said it wanted one datagram a read
and made room for one, so the kernel cut the rest off. The first session with the
owner's phone lost half of its packets at every speed and stayed black, while the
Wi-Fi lost none. The socket now makes room for a whole read and hands the
datagrams on one by one. Neither one computer nor an emulator shows this: only a
network card's driver glues.

**A dialing guest asks every STUN reflector at once**, each second until one
answers. One after another cost up to fifteen seconds where a network loses the
first packets, and without an answer there is nothing to knock with.

**The rule R8 needs for ML Kit is ours.** ML Kit makes its parts by name, with a
constructor its own rules forget to keep, and R8 took it out of the release
build. `proguard-rules.pro` keeps it.

**A release build of the application is tried in CI.** `e2e.mjs` looks into the
page, which only a debug build allows, and a debug build is not shrunk: every
step had passed and what people installed was broken. `e2e-scan.sh` installs a
release build, presses the scan button and asks the system whether the camera is
open.

## Consequences

- The phone opens a DHT client and, while it dials, connections to the Nostr
  relays of ADR 0116. All of it stops with the application.
- Two guests on one filtered network whose router neither passes traffic between
  its clients nor leads a public address back inside still do not meet. Nothing
  without a relay they can both reach would change that.
- "Ready" on such a network does not promise the browser viewer: a page has only
  relays (ADR 0203).

## Repaired: a change of the text size

Found on 2026-12-26 by the checks of `mobile.yml`. Android ends an application's
activity and makes a new one when the size of the text or of the display changes,
when the letters become bold, when the language changes its direction, and when the
system swaps its resources, as it does for another theme or another way to
navigate, and a fresh emulator soon after its start. The page then started over
and a guest in a session was back at "Connect to device". After that the scanner
said "Point the camera at the QR code" over an empty page until the application was
ended: Tauri makes a plugin once and hands it the activity of that moment, and
the camera library opens nothing for an activity that is gone.

**The manifest says that the activity takes every such change itself.**
`configChanges` names them all, `assetsPaths` for the resources among them, which
the SDK has since Android 16 and older versions obey too. The page lays itself out
for another display. The size of the text it asks the system for only once, when it
is made, so `MainActivity` tells it.

**The scanner lives through an activity made anew.** Android 10 and 11 make one
when the resources change, whatever the manifest says. `MainActivity` then makes
the plugins that need the activity again. The page starts over there, and with it a
guest's session.

A phone that shows its screen kept its guest through all of this before, because
`ScreenService` does that and not the activity.

Each change was made on emulators in GitHub's network, three times with the
application from before and three times with this one: the size of the text and of
the display, bold letters, another way to navigate, and from Android 13 on Arabic.
Before, every one of them made the activity anew on Android 12 to 15, and the
camera then opened 0 times in 57. Now none does, and it opens every time. Android 17
is the same but for the camera, which its emulator does not have. On Android 10 and
11 only another way to navigate still makes the activity anew: the camera opened
after it 0 times in 6 before and 6 times in 6 now.
`mobile.yml` changes both sizes during a guest's session, while a phone shows its
screen, and before the scanner, and asks the system each time whether the activity
is still the same.

## Verified

- The application on an emulator in GitHub's network reached a host behind the
  filter, with an invite that named only the direct transport, 0.3 s after its
  first knock; chat, files both ways and a second session worked, one clipboard
  step timed out. A second run from a machine whose NAT gives every destination
  another port did not connect: that pair needs a relay.
- The application and a host on one network, no relay answering: every step.
- `e2e-scan.sh` fails on v0.0.200 with the owner's crash and passes on the
  repaired build.
- The owner's case repeated on the owner's network, with an invite naming only the
  public address: nothing before, and with the answer from inside a connection in
  under a second, 31 fps, input to picture 58 ms in the middle, files, a second
  session. The phone's part was its application in a window.
- The owner's phone, a Pixel 9 Pro XL with Android 17: the scanner. On the
  computer's Wi-Fi it dialed the address inside for minutes and heard nothing;
  with the permission the host answered 11 ms after the phone learned that
  address, and asked its owner.
