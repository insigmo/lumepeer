# ADR 0207 — A portal that gave no picture says so

Status: accepted
Date: 2026-12-24

Extends [ADR 0110](0110-a-host-the-os-refused-capture-says-so.md) and
[ADR 0166](0166-a-desktop-with-no-capture-portal-says-so.md), which left this
case open.

## Context

On Wayland the portal's handshake answers once. ADR 0110 covered a dismissed
dialog and ADR 0166 a desktop with no portal for capture. Every other answer
was `MediaError::CaptureUnavailable`, on which the encode loop ends in silence.
After it the capturer has no stream and no handshake in flight ("capturer not
started"), and the controller does not start it again while the guest is still
counted as a viewer. So the guest hears nothing and redials its media stream
for as long as its window is open.

Seen on 2026-12-24 with KWin 6.3.5 in a session without a graphics card, whose
portal answered `Start` with "request didn't succeed": 254 dials in about three
and a half minutes.

## Decision

- A handshake that ended without a picture is `MediaError::PermissionDenied`
  to whoever asks the capturer for a frame, whatever went wrong in it: the
  portal's refusal, a call that failed, a thread that ended without an answer,
  a grant with no stream in it. The host then sends ADR 0110's `CaptureDenied`.
  A desktop with no portal keeps ADR 0166's answer.
- The capturer remembers it until it is started or stopped. A second guest that
  joins while the first still watches would otherwise get "not started" and
  redial in the same silence.
- The real reason is written to the host's log as a warning, since the guest's
  window cannot name it.
- No new reason on the wire. `CaptureDenied` says that the other device's
  system did not let its screen be recorded, that somebody there has to allow
  it, and that one can connect again. A portal that failed for a reason of its
  own is not always something a person can allow, but the rest of the text holds
  and so does the way out: a new session asks the portal again.
- It is not recorded in `MediaHealth`, for the same reason as in ADR 0110.

The virtual display's own handshake (ADR 0197) is not touched: it already says
why it failed, and the guest keeps the picture it had.

## Verified

On 2026-12-24, a Windows guest against the Debian VM in that same KWin session,
the same script before and after, about 30 seconds of a session each: before,
the guest redialed every 0.75 s for as long as it was watched; after,
not once, and the window said that the other device's system did not allow the
recording. The session stayed active, and a second one asked the portal again.
GNOME 48.7 on the same VM still gave its picture and its virtual display.

## Consequences

- A portal that fails once by accident ends that session's picture. Before, it
  ended just the same, without saying so.
- While one refused guest stays connected, the next one gets the same refusal
  without a new dialog on the host's screen.
- A capture that ran and then broke off is not covered. Its errors stay
  `CaptureUnavailable`, and a redial is the right answer to some of them.
