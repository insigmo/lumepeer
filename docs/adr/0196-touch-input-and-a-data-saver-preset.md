# ADR 0196 — Touch input and a data saver preset

Status: accepted; gestures and layout checked in a browser with an emulated
phone, not yet on a real touch screen
Date: 2026-12-22

Amends ADR 0136 and ADR 0187 (the presets) and ADR 0060 (the picture size).

The view window was built for a mouse. On a touch screen a finger arrived as a
mouse with one button: no right click, no scrolling, no way to hold a modifier,
and a cursor permanently under the fingertip.

## Decision

### A finger is a gesture, not a mouse

`view-touch.ts` owns every event whose `pointerType` is `touch`; `ViewInput`
skips them. A mouse and a pen go the way they always did. What the gestures send
is the existing pointer and wheel messages, so any host understands them.

| Gesture | Trackpad mode | Direct mode |
|---|---|---|
| one finger moves | moves the cursor by as much, faster for a fast finger | scrolls what is under it, or pans a zoomed picture |
| tap | click at the cursor | click at the finger |
| two-finger tap | right click at the cursor | right click between the fingers |
| rest 450 ms, then move | drag with the left button | drag from the finger |
| two fingers move | scroll | scroll |
| pinch | zoom the picture here | zoom the picture here |

Trackpad is the default where the main pointer is a finger, direct where a
touch screen sits beside a mouse. The pick is remembered on this device. A host
that is a phone is touched directly from either, and has a pick of its own
([ADR 0214](0214-a-window-takes-the-shape-of-the-phone-in-it.md)).

Two fingers decide once: whichever of a spread or a move comes first makes the
gesture a pinch or a scroll until every finger lifts. A second finger put down
during a drag is ignored. A finger that rested too long for a tap and lifted
before the hold does nothing: a click on somebody else's computer needs a clear
intention.

### The cursor is asserted, not reconciled

The host never says where its pointer is. The cursor channel carries a shape
only (ADR 0038). The window therefore keeps the cursor itself, draws it at once,
and sends its position before every action, not only when it moved. If someone at
the host moved the mouse in between, the click still lands where this window
draws the cursor. A position message from the host would add a round trip to
learn what is about to be overwritten.

The position is kept as a share of the picture, so a zoom, a pan or a rotation
leaves the cursor on the same pixel of the host's screen.

### Zoom keeps its size when the frame changes

Leaving `fit` makes the window ask for the largest picture (ADR 0060). The
larger frame arrived a moment later at the same scale per frame pixel, and the
picture jumped. The scale is now adjusted so the picture keeps its size on
screen. This also applies to zooming with Ctrl and the wheel.

### Extra keys

A row under the picture: the host's own modifiers, Escape, Tab, arrows, and
function keys on request. A modifier goes down on the host at the first tap and
is let go after the next key or click. A second tap locks it, a third lets go.
Everything held is released when the row closes, the window loses focus, or the
input grant is withdrawn.

The names follow the host's system, which the host already states in
`DeviceInfo` (ADR 0121). `view_host_os` hands it to the window. A host that has
not said gets the PC names.

The device's keyboard types into a field nobody sees, and the difference between
its old and new text is sent. Text goes as characters. With a modifier held the
same letter goes as a key position, because a shortcut listens for a key
(ADR 0065). The positions cover Latin and Russian letters, digits and basic
punctuation. Letters of other scripts are still sent as characters under a
modifier, so shortcuts typed from such a keyboard may do nothing.

### The data saver

A fourth preset, `economy`: 540 lines, 20 frames a second, at most
1500 kbit/s, and never a request for more than 1280×720. A window opens on it
when the main pointer is a finger and the browser says the connection is
cellular or that data should be saved. Few WebViews say either, and nothing is
guessed when they do not.

The bitrate needed a message of its own. A bitrate in `QualityAdjust` already
means the `quality` preset and makes the host spend more. `BitrateCeiling
{ max_kbps }`, protocol minor 25, is appended after `PeerLicense`; 0 lifts it.
It goes out with every preset, so a ceiling never outlives the preset that set
it. A value from 1 to 299 is malformed: the adaptive ladder's own floor is 300.
A host below minor 25 is not sent the message and still honours the size and the
frame rate.

On the host the ceiling lowers both the preset's bitrate and the one the encoder
is built with, because the first keyframe is the largest frame of all.

Measured with the rig of ADR 0200 on a scrolling 1920x1080 picture about as hard
as a film, H.264, through a relay: a host with an AMD encoder sent 970 kbit/s at
960x540 and 20 frames a second, against 8 to 15 Mbit/s on the ordinary preset; a
host with an NVIDIA encoder 440 kbit/s against 7.5 Mbit/s.

The ceiling is what the encoder is asked for, and AMD's H.264 encoder does not
always obey: on pure noise it sent 4.2 Mbit/s under this preset, and on the
ordinary one it went over its target by half on the film-like picture too. The
same card's H.265 encoder kept to its target.

### A notch is one click on X11

An X11 host pressed its wheel button once for every unit of the wheel message.
The unit is a pixel, so one notch of an ordinary mouse was 100 clicks, and a
finger's scroll would have been worse. The host now clicks once for every
`WHEEL_UNITS_PER_NOTCH` (100) and carries the rest over.

## Consequences

- Nothing new is authorized. The recognizer runs without the input grant,
  because zooming is local, but sends nothing then, and the host checks every
  message as before.
- On a phone the toolbar starts folded, wraps to a second line when opened, and
  its buttons are 44 pixels.
- On iOS an on-screen keyboard covers the page instead of shrinking it, so it
  will cover the row of keys. That belongs to the iOS client (plan batch 13).

## Not chosen

- **Holding a modifier here and sending it only with the next key.** It would
  leave no way to tap the Windows key alone, and the pointer path would need the
  same trick.
- **A long press for the right click.** It is the usual meaning on phones, but
  then dragging needs a second gesture, and selecting text is the more common of
  the two.
- **Letting the browser pinch-zoom the page.** It would enlarge the toolbar with
  the picture and move the coordinates every click is computed from.
