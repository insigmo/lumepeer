# ADR 0213 — An iPhone can show its screen, from iOS 27 on

Status: proposed, on hold since 2026-12-26 by the owner's decision
Date: 2026-12-25

Plan batch 18, step 3. Builds on
[ADR 0204](0204-the-iphone-application-is-built-but-not-published.md) and
[ADR 0212](0212-a-phone-is-a-host.md). This is the answer to "can it be done",
with nothing of it in the product yet.

## Context

The plan expected a Broadcast Upload Extension of ReplayKit: a process of its
own with about 50 MB of memory, into which the network and the encoder would
have to fit, with an App Group and a shared Keychain between it and the
application. iOS 27 changed that. ScreenCaptureKit, which this project uses on
macOS, came to the iPhone, and Apple's documentation says that a broadcast
extension is no longer necessary. In the SDK of iOS 27.1 the classes the
extension is made of are deprecated as "No longer supported".

## The answer

**Yes, to look at, on iOS 27 and later, from the application itself.** Below iOS
27 the application stays a guest, and says that showing the screen needs iOS 27.

- **The question.** `SCContentSharingPicker` is the system's own, asked at every
  start. An application on iOS can get a stream in no other way: every
  constructor of a filter is unavailable there.
- **In the background.** `UIBackgroundModes` needs `screen-capture`. Without it
  the stream ends with `SCStreamErrorMissingBackgroundMode` as soon as another
  application is in front.
- **The picture.** Width and height can be asked for. The frame rate, the pixel
  format, the queue depth and the crop cannot, so the host drops frames itself
  and takes the format it is given. The turn of the phone comes with each frame,
  as `SCStreamFrameInfoVideoOrientation`.
- **The encoder** is VideoToolbox, `encode/macos_videotoolbox.rs`.
- **The answer to a guest** is a local notification with buttons, "Allow
  viewing" and "Decline". The process is running while the screen is shown, so
  no push service, server or paid capability is involved.
- **Control does not exist.** The invite offers viewing only, the grant holds
  nothing else, and the guest is told that an iPhone can only be watched.

## What it takes to build

The Xcode project stays generated (ADR 0204). No target is added to it: no
extension, no App Group, no shared Keychain. `Info.ios.plist` gains
`UIBackgroundModes` and `NSScreenCaptureUsageDescription`. The application still
installs on iOS 16.4, because the framework is linked weakly.

ScreenCaptureKit is missing from the simulator's SDK, so its half is compiled
for devices only, and the build needs Xcode 27, which GitHub has under the label
`xcode-27`.

## Measured

On GitHub's Macs, 2026-12-25, from the throwaway branch `spike/iphone-host`:

- The picker, the stream and its output compile against the SDK of iOS 27.1 for
  an application whose oldest system is 16.4.
- `lumepeer-runtime` builds for `aarch64-apple-ios` once its clipboard library
  is left out, as on Android, and the encoder's `cfg` names iOS. A program with
  all of it in, stripped, is 23.6 MB. Nothing had to be cut out: not the
  history, not the address book, not sqlx.
- The application builds with Xcode 27.1 and carries both keys.
- As a process of a simulated iPhone the host let a guest in and sent H.264 of
  VideoToolbox: 44 pictures a second, 42 ms from input to picture in the middle.
  The screen was synthetic, 886 by 1920, and the encoder's speed took it down to
  530 by 1152 on that virtual machine.

| Memory (`phys_footprint`) | |
|---|---|
| waiting for a guest | 27 MB, 15 of them the test's own texture |
| in a session, freed memory given back | 36 MB, the same 15 included |
| in a session, freed memory kept by the allocator | 133 to 221 MB, 290 at the peak |
| alive on the heap in a session | 17 MB, the same 15 included |

So the runtime itself takes about 12 MB waiting and 21 MB in a session. The rest
is whole pictures, copied and freed for every frame, that the simulator's
allocator holds on to. An application has room for that. An extension with
50 MB would not have, without pictures that are never copied. A real iPhone was
not measured.

## The risk: the background

What decides whether this is good enough can be seen only on a real iPhone.

- A developer reports on Apple's forum that with another application in front a
  capturing application runs at the lowest priority, on the slow cores, and
  that on a busy phone its callbacks stop for more than a second 8 to 11 times
  an hour (iPhone 11 and 15 Plus, iOS 27 and 27.2.1). An audio session that
  plays silence nearly cured it; Apple has not said whether that is allowed.
  <https://developer.apple.com/forums/thread/865347>
- iOS is known to invalidate a hardware encoder session of an application in the
  background. Whether it does so during a screen capture is not documented and
  nobody was found who measured it. `macos_videotoolbox.rs` does not reopen an
  invalidated session today; a host on an iPhone would have to.

## What can be tried where

| | Simulator | Real iPhone, free Apple ID | Paid account |
|---|---|---|---|
| The page, the invite, the answer to a guest | yes | yes | yes |
| The runtime, the network, the encoder's path | yes, with a synthetic screen | yes | yes |
| The screen itself, the picker | no | yes | yes |
| The background, heat, battery | no | yes | yes |
| Giving it to anybody else, TestFlight, the App Store | no | no | yes |

A free Apple ID signs for the owner's own iPhone: the installation lasts 7 days
and is then made again, with at most 3 such applications on a phone. Background
modes are among what Apple lists for it. Building it takes Xcode 27, which runs
on Macs with Apple silicon only; GitHub's Macs do that. Installing it takes such
a Mac next to the phone, or a Windows PC with a sideloading tool, which was not
tried. The paid program is for giving the application to others.

## If the answer is yes

1. A trial on a real iPhone first: the picker, the stream, the encoder and
   nothing else, for ten minutes with another application in front. It answers
   the two questions above. If the encoder dies or the picture stalls for
   seconds, the plan stops there.
2. The host: a capturer of its own beside `capture/android.rs`, the encoder for
   iOS with reopening, `host.rs` split into what both phones share and what is
   Android's, the notification, the texts.
3. The guest says "an iPhone can only be watched" and shows no control.

## On hold

The owner chose the trial first, and on 2026-12-26 put the iPhone off for now.
The trial application is ready and was never run on a real iPhone, so the two
questions above are still open. No code for an iPhone host goes into the product
before they are answered.

The trial is on the branch `spike/iphone-host`, in `spike/iphone/trial`; its
README says how to install it, what to do for the fifteen minutes and how to
read the report. In a simulator it passed. The branch is kept until the decision
and is never merged.

## Needed from the owner to go on

- An iPhone or iPad with iOS 27.
- An Apple ID, typed in by the owner, and a way to install the trial: a Mac with
  Apple silicon and Xcode 27, or a Windows PC with a sideloading tool. The paid
  account is not needed for the trial.

## Not chosen

- **The broadcast extension for iOS 16 to 26.** It would bring those systems in
  at the price of a second host in a second process, under a memory limit, on an
  interface Apple has retired.
- **Private interfaces.** Ruled out by the plan.
