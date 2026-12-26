# ADR 0202 — The phone application is the viewer's page over the native guest

Status: accepted; since [ADR 0212](0212-a-phone-is-a-host.md) the application is
a host as well
Date: 2026-12-24

Plan batch 12. Builds on [ADR 0201](0201-the-guest-is-a-crate-of-its-own.md)
(the guest as a crate), [ADR 0203](0203-the-browser-viewer-is-the-view-window-on-a-page.md)
(the view window on a page) and [ADR 0196](0196-touch-input-and-a-data-saver-preset.md)
(touch). Batch 14 (iPhone and iPad) uses the same crate.

## Context

A phone needs the guest and nothing of the host: a picture, touch, sound, the
clipboard, files, chat. Two halves of that existed already. `lumepeer-guest`
holds a session and compiles for `aarch64-linux-android`. The browser viewer
puts the view window on a page and speaks to the guest through a narrow set of
functions, `crates/webguest`.

The plan said to add Android to `apps/desktop`. That project's crate captures
screens, injects input, installs a service and carries sidecars, and its page is
six windows of a host.

## Decision

**A Tauri project of its own, `apps/mobile`.** Its crate, `lumepeer-mobile`,
depends on `lumepeer-guest` and on nothing of a host. Its commands carry the
names `crates/webguest` exports, so one page runs over either: in a browser over
WebAssembly, on a phone over the native core with real UDP sockets, mDNS and the
DHT. It is a member of the workspace, and the same crate opens a window on a
computer, which is how it is developed and tested without a phone.

**The page is the browser viewer's.** `apps/desktop/src/web/page.ts` is the part
both share. `src/web/main.ts` is a browser's start, `src/mobile/main.ts` a
phone's. Pictures, sound and cursors cross as raw bytes in the answer to a
command, never as JSON.

**What a page cannot do is one small plugin, `Device.kt`:** keep the screen lit
during a session, take the whole screen, put a received file into Downloads
through `MediaStore`, and keep the device's key. The key is sealed with AES-GCM
by a key that never leaves Android's keystore, and the application is excluded
from backups, so a copy of the phone's data is not a copy of its identity.

**An invite arrives three ways,** all of them the formats of ADR 0192: scanned
from a QR code, opened as a link, typed or pasted. A link fills the form in and
does not connect: whoever sends a link does not decide that a session starts.
The camera is asked for when the person presses "Scan", and not before.

**One signed APK for arm64 in every release.** Its key was made once and is kept
as the macOS one is (ADR 0128): a file with the owner, a copy in the
repository's secrets as `ANDROID_SIGNING_P12` and `ANDROID_SIGNING_P12_PASSWORD`.
The release checks the finished APK against the fingerprint of that key, because
Android refuses an update signed with another. The release waits for the APK as
it does for every other system's build. There is no bundle for Google Play: the
owner has no account there.

**Android 10 is the oldest supported.** `MediaStore.Downloads` is what lets a
file be stored without asking for access to all files, and it begins there. The
WebView is updated by Play and does not follow the system's version. One without
WebCodecs is told so by name.

## Consequences

- A change to the view window reaches computers, browsers and phones at once.
- `cargo build --workspace` builds the application too. Its build script writes
  a stand-in page where the real one was not built.
- The scanner is ML Kit's, which needs Google Play services. On a phone without
  them the scan ends and the field for the code is still there.
- Links on `https://insigmo.github.io/lumepeer/c` open the application by
  themselves only when `https://insigmo.github.io/.well-known/assetlinks.json`
  names its key, and that address belongs to another repository,
  `insigmo/insigmo.github.io`. It does since 2026-12-24. Where a phone has not
  read that file, such a link opens the page of ADR 0192, whose "Open in the
  app" leads here.
- The application does not update itself. A new APK is installed over the old
  one by hand.
- Nothing keeps a session going in the background: there is no foreground
  service, so Android freezes the application when it likes.

## Verified

- In a window on Windows against a host with a synthetic screen
  (`apps/mobile/e2e.mjs`): 1920 by 1080 at 28 frames per second, 70 ms from
  input to picture at the median, a click made with a finger, a key, the
  clipboard and a 3 MiB file in both directions, chat, leaving and connecting
  again.
- On an emulator: `.github/workflows/mobile.yml`, the same steps, started by a
  link.
- That a link is not lost on the way in (2026-12-26). Up to wry 0.57.1 a page on
  Android that asked before the UI thread had noted its address was taken for
  `about:blank` and refused, so now and then the form stayed empty. With the UI
  thread held up on purpose that was 20 cold starts out of 30 with wry 0.57.0
  and none out of 30 with 0.57.4.
- Not yet: a real phone, its camera, its sound, returning to a session from the
  background, and an update over an earlier release.
