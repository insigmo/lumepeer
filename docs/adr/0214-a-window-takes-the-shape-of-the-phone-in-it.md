# ADR 0214 — A window takes the shape of the phone in it

Status: accepted
Date: 2026-12-25

Amends ADR 0196 (touch) for the guest of a phone, which ADR 0212 made a host.
Plan batch 18, step 2.

## Context

The view window was made for the screens of computers. A phone's is upright and
turns. In a window of 1280 by 720 it was a strip with a black field on each side,
and a finger moved a cursor over it that a phone does not even have.

## Decision

**A host is a phone if it names Android or iOS as its system** (`DeviceInfo`,
ADR 0121). A computer with an upright monitor is still a computer. Until the host
has said, it is taken for one. The window now asks four times a second instead of
once, so that the first tap is already the right one.

**A phone is touched where the finger is.** `direct` is the mode for a host that
is a phone, from any device. The switch stays, and the pick is remembered for
phones and for computers apart. A pick made before the host has said what it is
counts for what it turns out to be.

**As a trackpad, the finger moves a dot of ours.** A phone draws no cursor and
announces none, so the one that is moved has to come from here.

**Back, Home and Recent apps are there while they do something:** the host runs
Android and the input grant is live. Where the main controls are touched they
stay on the folded toolbar too, beside the keyboard: a phone starts folded, and
in full screen its own gestures belong to itself.

**A phone that does not obey says why.** While the grant is missing on an Android
host, a note at the bottom of the picture names both reasons there can be: the
person allowed viewing only, or the accessibility service is off. It goes after
ten seconds or with the grant, and comes back at a press on the picture. The
protocol does not say which reason it is.

**The window on a computer is made for the picture.** Its longer side is the 1280
a view window is wide, or less where the work area ends, title bar and borders
included. It keeps its middle and stays inside the work area. Turning the phone
does it again; the same picture in another size does not, or the window and the
picture, which is encoded for the window, would chase each other.

**A size a person chose is theirs.** The application remembers the size it gave a
window. A window with another one is left alone from then on, turned phone or not.
Full screen, maximized and minimized windows are not touched either, and are made
for the picture when they come back from it.

**A phone that watches a phone takes the whole screen by itself.** The system's
bars are all that keeps the picture from filling it. The button gives them back.
A browser goes full screen only at a click, so there the button is the way in.

**The zoom counts the longer side.** A frame of another size used to be matched by
its width, and a zoomed picture shrank to less than half when the phone turned.

## Consequences

- The window opens in its usual shape and changes a moment later, when the host
  has named its system and sent a picture.
- `view_window_fit` is a new command of the view window. A page has no window of
  its own and refuses it, which the window takes for an answer.
- The camera's cutout stays outside the picture on a phone, as ADR 0202 has it.

## Not chosen

- **Shaping the window for every host.** Nobody asked for a computer's window to
  move, and a monitor is about the shape the window has.
- **Turning the size a person chose with the phone.** It would keep their scale,
  and move a window they had put where they wanted it.
- **Turning the guest's phone with the host.** Whoever holds it does that.
- **A finger that is passed on as it moves.** In `direct` a moving finger scrolls
  by the wheel, and a held one drags, as on any host. It works on a phone, and a
  second meaning for the same gesture would have to be learned.

## Verified

2026-12-25, against the rig of `tools/browser-spike` with `--phone`, a synthetic
screen of 862 by 1920 that turns every ten seconds, on a host made to call itself
Android:

- The view window of Windows 11, on a screen of 3840 by 2160 at 250 %: 350 by 780
  for the upright phone and 1280 by 574 for the lying one, with bars of 1.5 pixels
  at most, inside the work area. Full screen and maximized it stayed as it was
  through a turn and had the right shape once out of it. Sized from outside, it
  kept that size through a turn. For a host that is a computer it stayed at 1280
  by 720.
- The phone application's page over its native core, in a window on Windows that
  emulates a phone of 412 by 915 with a finger: a picture of 411 by 915, full
  screen by itself, the three buttons on the folded toolbar, and taps that reached
  the host within a thousandth of where they were, upright, lying, and in an
  upright phone that shows a lying one.
- Not yet: two real phones, a phone in a browser, the window on macOS and Linux,
  and the dot of the trackpad on a real screen.
