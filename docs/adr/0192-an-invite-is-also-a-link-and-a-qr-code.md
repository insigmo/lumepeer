# ADR 0192 — An invite is also a link and a QR code

Status: accepted
Date: 2026-12-22

Builds on [ADR 0016](0016-reusable-invites-and-guest-side-connection-history.md)
(what an invite is), [ADR 0062](0062-an-invite-code-that-does-not-change.md) (it
lives for a year and survives a restart) and [ADR 0170](0170-the-session-host-hands-out-the-invite-and-one-mark-everywhere.md)
(who issues it).

## Context

An invite was a string of about 440 characters to copy out of one window and
paste into another. Between two computers that share no chat, or from a phone,
that is the hardest step of a connection.

## Decision

**One code, three spellings.** The invite code itself does not change. The
parser (`invite_code_in`, `crates/net/src/ticket.rs`) reads it from

- `lumepeer1:<base32>` — the bare code, as before;
- `https://insigmo.github.io/lumepeer/c#lumepeer1:<base32>` — the link;
- `lumepeer://c#lumepeer1:<base32>` — the same link for the system to open.

A link to any other place is refused rather than searched for a code: a string
that looks like an invite inside somebody else's address is not one.

**The code is in the fragment.** A browser does not send what follows `#`, so
the page's server never learns who invited whom. The page
(`deploy/pages/c/`) has no script but its own, contacts nobody, and its content
security policy forbids both. It offers one button, which opens the
`lumepeer://` link, and where to download Lumepeer.

**The Rust side draws the QR code.** `invite_qr` takes the code on screen and
returns an SVG. It is a pure function: it issues nothing, so what is drawn is
the invite the window already shows, whichever process issued it (ADR 0169).
The code is black on white in every theme, because cameras read an inverted one
badly, and its white margin is drawn with it.

**A link fills the form in and stops there.** Whether the app was started by
the link or was already running, the code lands in the connect field, the
window comes to the front, and a line says that nothing connects until Connect
is pressed. A link can come from anybody's mail; opening one must not dial a
stranger's machine. Keyboard focus is not moved to the form or the button
either, so an Enter somebody was already typing cannot press Connect for them.

**An already running app takes the link.** On Windows and Linux an opened link
is a second launch, and the single-instance plugin (feature `deep-link`) hands
its argument to the first process. macOS delivers the link to the running app
itself. The link is never written to the log.

## Measured

A code with everything a real host puts in — relay URL, two LAN addresses, one
VPN address, a public IPv4 and an IPv6 one, and the obfuscated transport's
address and fingerprint — is 442 characters. Its link makes a version 12 code
at error correction level L, 65 by 65 modules, against the version 20 this
batch set as the limit. So nothing is cut from the code. A test keeps the
version at 20 or below (`a_real_invite_fits_a_code_a_phone_reads_off_a_screen`).

The picture is shown at its own size, five whole pixels to a module. The first
version scaled it to a fixed 320 pixels, about 4.4 to a module, and a software
decoder (jsQR) could not read a screenshot of it on a display at 100 %. At five
pixels it reads screenshots of the dialog at 100, 125, 150 and 200 % scaling.
No phone camera has been tried yet.

Level L is enough: a screen does not get torn or dirty, and less redundancy
means larger modules.

## Consequences

- The page has to be published for the `https://` form to lead anywhere. The
  workflow is `.github/workflows/pages.yml`; GitHub Pages itself is switched on
  by the repository's owner (Settings, Pages, Source: GitHub Actions). Until
  then the QR code leads to a 404, while the code inside the link still works
  when pasted into the connect form.
- The address is now part of every link handed out. Moving the page means
  keeping the old address alive, or old QR codes stop working.
- The scheme is registered by the installers. A build run from the source tree
  does not own `lumepeer://`.
- Two dependencies: `qrcode` (without its image support it depends on nothing)
  and `tauri-plugin-deep-link`. Neither needs anything installed at run time.
  None of the plugin's webview commands is granted to a window.
