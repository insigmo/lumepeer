# ADR 0211 — A phone brings up its own keyboard

Status: accepted
Date: 2026-12-25

Amends ADR 0196 (touch) and ADR 0202 (the phone application).

## Context

On the owner's phone the picture and the touch control worked, and a click into
a text field of the computer did nothing more: no keyboard came up. There was
one, three steps away: open the folded toolbar, show the row of extra keys, press
the keyboard in it.

The phone cannot know that a field was clicked. It has a picture, and the host's
cursor on some systems. An I-beam cursor is no answer: it also appears over the
text of any web page, and a host on Wayland sends no cursor at all.

## Decision

**The host says it.** `TextField { focused }`, protocol minor 28, from host to
guest. It is sent after a left click of a guest that advertised `text-field`,
whose input the host performs. It carries one bit: whether typing would put text
there. Never what the field is, whose it is or what it holds.

**Only a guest without keys asks.** The page advertises `text-field` where the
main pointer is a finger. For any other guest the host does not look at all,
because a browser that is asked about its focus starts describing its pages to
assistive technology, which costs it work.

**On Windows, UI Automation answers.** The host looks 150 ms after the click, and
once more 450 ms later if it saw no field: the focus moves a moment after the
click, and a browser has to begin describing its page first. What counts is what
the element can do, not what it is called. It must take text and not be read
only. A search box is a combo box to the system, a terminal is a document, and
so is a page that only shows text. An application that hangs is given up on
after half a second, and then nothing is said.

**Elsewhere the host says nothing.** macOS and Linux have ways to ask, and none
of them is written. There, and in anything that does not answer UI Automation
(a virtual machine's window, a game), the keyboard is brought up by hand.

**By hand is one tap.** The folded toolbar, which is how a phone starts, has the
keyboard button beside the one that opens it.

**A keyboard goes the way it came.** One that came up for a field goes when a
click leaves the field. One a person asked for stays until they fold it away.
The row of extra keys comes and goes with it, unless it was open before.

**A folded keyboard is seen by the window growing.** Android folds the keyboard
away without telling the page and leaves the focus where it was; asking for the
focus again then does nothing. The page takes the focus off when its window grows
back by more than a row of suggestions.

## Consequences

- An older host ignores the feature string, and an older guest never advertises
  it, so neither is sent anything it cannot read.
- Nothing is said on the secure desktop: the question is put to the process's
  own desktop, and the click landed on another.

## Not chosen

- **Following the focus all the time.** The host would report focus changes the
  guest did not cause, and every application on it would be observed for the
  length of a session. A look after a click is enough for a finger.
- **Raising the keyboard at every click.** It covers half of a phone, and most
  clicks are not into text.

## Verified

2026-12-25:

- On Windows 11, against a text box, a rich text box, a button, a check box, a
  console, and in Chrome an input, a search box that is a combo box, an editable
  block, a password, a read-only input, a list, a button, a check box, a link and
  a bare page. Each was told apart correctly, within 100 ms the first time and a
  few milliseconds after that.
- On a Pixel 9 Pro XL with Android 17, against a host on Windows with a synthetic
  screen: the keyboard came up at a click with a text box in focus and went at a
  click with a button in focus. It came up again after being folded by hand,
  stayed through clicks when asked for by hand, and what was typed reached the
  host.
- Not yet: iPhone and iPad, a phone in landscape, and a click that itself moves
  the focus of a real desktop, since that host performs no input.
