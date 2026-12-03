# ADR 0174 — The view window's hotkeys are short, and the operator's to change

Status: accepted
Date: 2026-12-03

Amends [ADR 0090](0090-the-keys-a-view-window-never-sees.md) (the release
chord `Ctrl+Alt+Shift+K`), [ADR 0107](0107-every-chord-goes-to-the-remote-machine.md)
(the grab leaves "everything under exactly `Ctrl+Alt+Shift`" to the window)
and [ADR 0158](0158-a-host-lets-go-of-every-encoder-and-a-mac-looks-like-a-mac.md)
(the Mac prefix `⌃⌥⌘`).

## Context

The remote-screen window keeps eight chords for itself: full screen, next
picture size, fit and centre, chat, send `Ctrl+Alt+Del`, hide the toolbar,
give the system keys back, and the video statistics. Every one of them was
`Ctrl+Alt+Shift` and a letter (`⌃⌥⌘` and a letter on a Mac), listed in the
toolbar's settings popover under the quality and power controls.

The owner, 2026-12-03, about that list: it should not be in the toolbar; it
belongs in the settings window as a tab of its own; the chords should be
changeable; and they should be simpler than four keys at once.

Two things made the long prefix more than a habit:

- the keyboard grab (ADR 0107) sends every chord to the host except the
  ones it knows to be the window's own, and it knew them only as "exactly
  `Ctrl+Alt+Shift`";
- `Ctrl+Alt` on its own collides with `AltGr`, which Windows reports as both:
  a Polish `ć` is `AltGr+C`.

## Decision

1. **The defaults are `Ctrl+Alt` and one key** (`⌃⌥` and one key on a Mac):
   `Enter` full screen, `M` next picture size, `0` fit and centre, `C` chat,
   `End` send `Ctrl+Alt+Del`, `H` hide or show the toolbar, `K` system keys
   to the host or here, `S` video statistics. `Enter` and `End` follow
   VMware and Remote Desktop. The keys avoid what common desktops already
   give `Ctrl+Alt`: `T` (a Linux terminal), `L` (lock), `Del`, the arrows
   (workspaces) and the function keys (Linux consoles).
2. **A key typed with `AltGr` held never matches** (`getModifierState
   ('AltGraph')`). It travels on as the character it makes.
3. **Every chord is the operator's to change**, in a new Shortcuts tab of the
   main window's settings. Click a chord, press the new one. A chord must
   hold `Ctrl` or `Alt` (`Control` or `Option` on a Mac), so no binding can
   swallow plain typing; `Win` is refused off a Mac, where the shell claims
   its chords first; `Escape` and `Tab` cannot be bound; `Ctrl+Alt+Del` and
   `Ctrl+Alt+F1`… are refused as the system's; a chord already bound to
   another action is refused by name. One button puts every chord back.
4. **The bindings live in `localStorage`** (`lumepeer.hotkeys`, only the
   chords that differ from the defaults), which every window of the app
   shares. An open view window picks a change up from the `storage` event,
   the same way it follows the theme (ADR 0168).
5. **The keyboard grab is told the chords.** `view_keyboard_grab` takes an
   optional `local_chords` list (virtual key and the exact modifiers); the
   view window sends it when it opens and whenever the bindings change.
   `lumepeer_guestkeys::route` leaves exactly those chords to the window and
   sends every other one to the host — `Ctrl+Alt+Shift+K` included, now that
   it means nothing here.
6. **The toolbar no longer lists the chords.** Its settings popover keeps the
   picture and power controls only.

## Consequences

- `Ctrl+Alt` plus a letter can still collide with a host application's own
  chord. That is the trade for two keys instead of three, and the operator
  can move any chord that gets in the way.
- Until a view window has sent its list, a grab leaves no chord to it. The
  window sends the list before anything else, and clicking another window
  releases a grab anyway (ADR 0107), so there is no way to be locked in.
- The chords are a per-machine preference, not an account setting: they do
  not follow the operator to another computer.
- Not verified on a real pair: the Windows grab with the new list, and a Mac
  with `⌃⌥`. The webview side and `route` are covered by unit tests.
