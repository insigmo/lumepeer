# ADR 0203 — The browser viewer is the view window on a page

Status: accepted
Date: 2026-12-24

Plan batch 13. Builds on [ADR 0192](0192-an-invite-is-also-a-link-and-a-qr-code.md)
(the page an invite link opens), [ADR 0200](0200-the-browser-guest-is-iroh-in-wasm.md)
(iroh in WebAssembly, through a relay) and
[ADR 0201](0201-the-guest-is-a-crate-of-its-own.md) (the guest core).

## Context

An invite link should be enough to see and control a machine, with nothing
installed. The transport and the session are there. What was missing is a front
end, and somewhere to publish it.

## Decision

1. **The page is `view.html`.** The desktop's view window already decodes with
   WebCodecs, takes the mouse, the keyboard and touch, and has the toolbar, the
   chat and the settings in 13 languages. `vite.web.config.ts` builds the same
   page and replaces two imports, `@tauri-apps/api/core` and
   `@tauri-apps/api/window`, with `src/web/tauri.ts`. The commands the window
   sends are answered by `WebSession` (`src/web/session.ts`) instead of Rust.
   There are no branches for the browser in the window's own code.
2. **`crates/webguest` is only the boundary.** It wraps `lumepeer_guest::session`
   for `wasm-bindgen`. Events and control messages cross as the JSON of the
   protocol's own types; pictures, sound and cursors cross as bytes.
   `src/web/messages.json` holds examples of both directions. A Rust test and a
   TypeScript test read the same file, so the two sides cannot drift apart.
3. **The invite page asks which way.** `deploy/pages/c/` offers «Open in the
   browser», which leads to `c/web/`, and «Open in the app». The code stays in
   the fragment, which a browser never sends.
4. **Nothing starts without a click.** The page shows a form first. The click is
   what browsers require before sound, and it keeps a link preview from knocking
   at somebody's machine. The host asks for consent as it does for any guest.
5. **A guest is new on every visit unless asked otherwise.** «Remember this
   device» keeps its key in IndexedDB, so the host recognises it next time.
   Unticking the box deletes the key. A second tab gets a key of its own: two
   connections with one key would push each other out.
6. **Files copied on the host reach every front end.** Copying is the only way a
   person at the host offers a file (ADR 0047), and the guest core did not know
   those messages. It does now: `Event::FileOffered` covers both kinds.
7. **`ci/build-web.sh` builds it, for CI and for Pages alike,** and reports the
   size of the module. `wasm-bindgen` is installed in the version `Cargo.lock`
   names.

## Security

- The policy allows the page's own scripts, WebAssembly, and connections to
  `https:` and `wss:` addresses. That is wider than one relay because a host may
  name a relay of its own in its invite. There are no third-party scripts.
- `frame-ancestors` has no effect in a `<meta>` policy and GitHub Pages sets no
  headers, so the page itself refuses to start inside a frame.
- The remembered key lies in IndexedDB unencrypted. iroh needs the key itself,
  so it cannot be a non-extractable `CryptoKey`. Anyone who can read the browser
  profile can read it. It lets a stranger ask as this device; consent, or the
  device password, is still asked for.
- Every project page under the same `github.io` name is one origin and could
  read that key. Before a project that is not trusted equally is published
  there, the viewer needs a domain of its own.
- The clipboard is read only on the paste shortcut and only if the host accepts
  it. A denial is remembered for the visit.

## Size

| | Bytes |
|---|---|
| WebAssembly module | 3,326,486 |
| the same in gzip | 1,212,940 |
| scripts for the first picture, gzip | about 190,000 |

The `web` profile optimises for size with fat LTO. `wasm-opt` is not used.

## Measured

`browser-spike-rig host` behind an `iroh-relay` on one machine, synthetic screen
of 1280x720, AV1 from libaom, the default preset. «Input to picture» is the time
from a pointer move to the first picture handed to the decoder that knows of it.

| Picture | Guest | fps | kbit/s | input to picture, median / p90 |
|---|---|---|---|---|
| film | desktop runtime | 30.1 | 4018 | 29 / 42 ms |
| film | the page, Chrome | 30.1 | 4003 | 41 / 67 ms |
| moving bars | the page, Chrome | 30.1 | 1401 | 35 / 60 ms |

The page keeps up with the desktop guest and adds about 12 ms. No real network
is in these numbers; the relay adds its distance to both.

## What works where

Checked on 2026-12-24 with `tools/browser-spike/page.mjs` and the same steps in
Playwright's builds, all of them headless.

| | Chrome, Windows | Firefox 162, Linux | WebKitGTK, Linux |
|---|---|---|---|
| picture | AV1 | AV1 | not checked: no AV1 there |
| mouse and keyboard | yes | yes | not checked |
| chat, files both ways | yes | yes | yes |
| clipboard text both ways | yes | not checked | not checked |
| sound (Opus tone into `Sound`) | yes | decoder present | decoder present |
| back after 6 s without a relay | not checked | yes, by itself | not checked |
| system shortcuts in full screen | Keyboard Lock API | not offered | not offered |

Not checked at all: Edge, Safari, a phone, a real host, H.264 and H.265 on this
page, and sound from a real host.

Known limits:

- A browser that decodes no AV1 sees nothing from a host without a hardware
  encoder, whose one encoder is libaom (ADR 0162). The desktop has a decoder
  worker for that; a page does not. It says so instead of staying black. Safari
  on a machine without AV1 hardware and WebKitGTK are such browsers.
- No terminal, microphone, tunnels, folders or file manager.
- A received file is held by the browser until it is whole.
- An invite that names no relay cannot be used, and the page says that.

## Consequences

- A change to a command of the view window has to be answered by `WebSession`
  too. An unknown command is refused, which the window already handles.
- `pages.yml` now also runs when the interface or the guest's crates change.
