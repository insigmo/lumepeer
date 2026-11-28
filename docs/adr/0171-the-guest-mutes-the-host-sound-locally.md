# ADR 0171 — The guest mutes the host's sound in its own window

Status: accepted
Date: 2026-11-28

Amends [ADR 0137](0137-host-audio-comes-with-the-picture.md), whose
consequences said there is no mute button on either side.

## Report

The host's sound comes with every picture (ADR 0137), and a view window had
no way to turn it off: the toolbar held only the microphone (ADR 0028). The
release audit of 2026-11-08 asked for a Sound button; the owner decided the
guest mutes locally, the stream keeps flowing, the protocol stays as it is,
and the host gets no toggle of its own.

## Decision

### 1. Muting stops the speakers, not the stream

Each view window holds one `audio_muted` flag (`ViewState`, shared through
`ViewFeed` and `MediaTarget`), read by the `audio-playout` thread of every
media pass. While it is set the host's `A` stream is still accepted, read and
Opus-decoded — `audio_in` keeps counting what arrives — and the thread hands
nothing to the device: it closes the `AudioPlayer` instead. Closing is the one
flush every backend has (the trait has no other), so the up to 200 ms WASAPI
keeps buffered goes with it and the silence is immediate. The first chunk
after unmuting opens the device again, so sound returns on the next 20 ms
chunk with nothing queued from the muted stretch and no redial.

Nothing travels to the host. `AudioStop` was not used: a guest can send it,
but there is no message that turns the host's audio back on.

### 2. The button

`view_audio_mute { peer, muted }` sets the flag; it is checked with
`check_view_window` (that peer's own view window only) and allowed by
`allow-view-audio-mute` in `capabilities/view.json` and
`capabilities-pilot/view.json`. No grant is involved: the sound is already
this guest's to hear.

The Sound button sits next to the microphone, with `aria-pressed` true while
sound plays. It is shown only once the host's sound has reached the window,
so a host with nothing to send is not offered a mute. No `AudioStart` crosses
the wire (ADR 0137 starts audio with the picture), so "the host sent sound"
is the guest accepting an audio stream; the frame and chunk responses carry
it as flags bit `0b1000` (`VIEW_FLAG_AUDIO`), the way they carry the input
grant and the recording statement. The state belongs to the window — it
survives a media redial and a session coming back into the same window — and
is not remembered: a new window plays sound. There is no hotkey; the
`Ctrl+Alt+…` chords are taken (`view-hotkeys.ts`) and every other key goes to
the host.

## Consequences

- The microphone and the sound are independent switches.
- While muted the device is closed, so the OS shows nothing playing; the
  host still spends its ~96 kbit/s on audio nobody hears.
- Unmuting reopens the device; a device that fails then is retried like any
  other failed device (ADR 0137), every 2 s.
- Covered by `view::tests::muted_speakers_play_nothing_and_unmuting_plays_the_next_chunk`
  and the toolbar's unit tests. Not heard on a real pair (`e2e/matrix`,
  `test_audio.py`).
