# Switching H.265 off on every installed copy (ADR 0190)

Every release since v0.0.196, and the Windows x86-64 one since v0.0.195, can use
H.265 through the machine's own encoder and decoder. Since ADR 0216 it does so only
where the person turned it on. If it has to stop — a letter about patents, a driver that breaks
pictures — it can be switched off on every installed copy without a new
release, through the update manifest the clients already read.

## What to change

One field, `"h265": false`, at the top level of **both** manifests:

- `latest.json` on the latest stable release
  (`https://github.com/<owner>/<repo>/releases/latest/download/latest.json`),
  which stable clients and every session host read;
- `beta.json` on the rolling `beta` release, which beta clients read and which
  the release workflow carries the field over from.

Everything else in the files stays as it is. The script does both:

```sh
tools/h265-switch.sh off    # switch H.265 off everywhere
tools/h265-switch.sh on     # lift that "off" again
tools/h265-switch.sh show   # what the two manifests say now
```

It needs `gh` signed in with write access to the repository, and `jq`. By hand
it is the same three steps for each file: `gh release download <tag> --pattern
latest.json`, add `"h265": false` with an editor or `jq '. + {h265: false}'`,
`gh release upload <tag> latest.json --clobber` (and the same for `beta.json`
on the `beta` release).

## What then happens

- A session host checks the channel a few minutes after it starts and then on
  a fixed interval (`UPDATE_FIRST_CHECK_DELAY_SECS`,
  `UPDATE_CHECK_INTERVAL_SECS`); a client checks at launch unless the person
  turned that off, and whenever they press "Check for updates". A client of
  the person's that is attached to a session host takes the word from it.
- From then on that copy does not offer H.265 as a host and does not declare
  it as a guest. A session that is running keeps its codec; the next session,
  or the next redial, is H.264 or AV1.
- The word is kept on disk (`h265-off-by-channel` in the account's directory,
  beside the person's own `h265-on`). It holds offline, across restarts and
  across updates, until a manifest says `"h265": true`. A manifest without the
  field, one that does not parse or one that cannot be fetched changes
  nothing.
- `"h265": true` only lifts the channel's own "off". It does not turn on H.265
  for a person who has it off, and a build without H.265 has none to turn
  on.
- A new release keeps the field: the `manifest` job copies it from `beta.json`
  into the new `latest.json`. So there is no need to repeat the switch after a
  release, and a release does not undo it.

## Limits

- A copy that never checks the channel — the person turned the launch check
  off, never presses the button, and no session host checks for it — never
  hears the word. A session host installed from the `.msi` does not check the
  channel itself (ADR 0169 §8).
- Nothing is sent anywhere and nothing new is fetched: the field rides in the
  file each copy already downloads. GitHub may serve the old file for a few
  minutes after the upload.
