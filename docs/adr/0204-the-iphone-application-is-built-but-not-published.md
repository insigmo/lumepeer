# ADR 0204 — The application for iPhone and iPad is built, but not published

Status: accepted; whether an iPhone becomes a host is
[ADR 0213](0213-an-iphone-can-show-its-screen-from-ios-27.md), not decided yet
Date: 2026-12-24

Plan batch 14. Builds on
[ADR 0202](0202-the-phone-application-is-the-viewers-page-over-the-native-guest.md),
whose application this is.

## Context

iOS installs only what Apple's own service has signed for it: through the App
Store, through TestFlight, or on the developer's own devices. Each needs an Apple
Developer Program account. The owner decided on 2026-12-24 to go on without one
for now, and to have the application built and tried in a simulator.

## Decision

**The same crate and the same page.** `apps/mobile` builds for iOS too. What
differs is in `device.rs`: the key lives in the Keychain, a received file goes to
the application's documents, which the Files application shows, and
`UIApplication` is asked not to dim the screen during a session.

**The Xcode project is generated for each build and not kept.** What iOS has to
be told (why the camera is wanted, why the local network is, that the documents
are the person's) is in `Info.ios.plist` and `tauri.conf.json`. A project in the
repository would be some hundred files nobody here can open.

**It is tried in a simulator on GitHub's Mac** by `mobile.yml`, with the steps the
Android application is tried with. Appium reaches the page there: WebKit has no
devtools protocol another program can speak. The content security policy is
switched off for that one build, because Appium runs its scripts in a way the
policy forbids.

**What looked like a page that hangs was the way to it (2026-12-26).** Five of eight
runs in the simulator looked at failed, for two reasons:

- Appium could be let in before the page had loaded. What `e2e.mjs` counts with went
  into the empty page before it and was gone with that one, while the picture was
  there. It now waits for the form first.
- Appium gave up after 120 s without an answer. The page was not at a stand: while
  one answer took 48 s, its own timer never paused for more than two, and the answer
  told of the moment it was asked for. Answers share their way with the reports of
  WebKit's inspector, and Appium asks for one about every request. A picture is a
  request here: 15 000 reports and 10 MB in a minute. `mobile.yml` takes that out of
  Appium's source, for which its driver has a fixed version, and nobody listens to
  the simulator's log any more. The answer in the middle then takes 26 to 31 ms and
  not 73 to 91. The first picture after a start of the simulator can still hold one
  up, for 10 to 60 s in six runs. So `e2e.mjs` gives the page its time by the
  page's own clock, and the simulator goes without its push service, which kept
  half a processor busy with its complaints.

**Nothing is published.** No release carries an iOS file: without a signature it
would install nowhere.

## Consequences

- On an iPhone a session is held in Safari, through the browser viewer of
  ADR 0203, until there is an account.
- Sound needs iOS 26, the first whose WebView has `AudioDecoder`. An older one
  shows the picture and says that there is no sound. iOS 16.4 is the oldest that
  decodes the picture.
- Full screen on an iPhone hides the toolbar and leaves the status bar.

## Open, and waiting for an account

- Signing, TestFlight and the release job.
- `apple-app-site-association`, which lets a link on `insigmo.github.io` open the
  application: it names the account's team.
- Finding a computer on the same network by mDNS needs the multicast entitlement,
  which Apple grants on request. The addresses in the invite, the DHT and the
  relay do not depend on it.
- A real iPhone and iPad: the camera, sound, the hardware keyboard and the
  trackpad.

## Verified

2026-12-25, on a simulated iPhone with iOS 26.5 on GitHub's Mac, against a host
with a synthetic screen: the invite of a link, the picture (17.7 fps, input to
picture 99 ms in the middle), clipboard both ways, chat, a 3 MiB file each way,
the received one in the application's documents, a second session. The first runs
found one fault of the application: iOS enlarged the page for the chat's field
and left it so, with the buttons off the screen. Fields now have letters of
16 px, which it leaves alone.

Not tried: a real iPhone or iPad, the camera, a hardware keyboard.
