# 0210. A release does not wait for the Mac

Date: 2026-12-25

## Context

A release was tagged once every test and every bundle was done, the Mac's
included. GitHub gives a repository few Mac runners, and a release asked for
five at once: two bundles, clippy, the tests and the iOS check. In the run of
2026-12-25 09:08 every Windows, Linux and Android job had finished in eleven
minutes; the Mac's tests had only just been given a runner. A stuck Mac job
stopped the release for everyone, and the next one with it, because releases
run one at a time.

## Decision

- `release.yml` tests, builds and publishes Windows, Linux and Android. Its last
  job starts `release-macos.yml` on the tag it published.
- `release-macos.yml` runs the Mac jobs of `ci.yml` and the two Mac bundles on
  that tag. Only when all are green does it add the files to the release, the
  `darwin-*` entries to `latest.json` and `beta.json`, and the links to the
  downloads table. Until then the table's Mac row links to the last release that
  has a Mac build.
- It is a workflow of its own, not a late job of `release.yml`: a run holds the
  `release` concurrency group until its last job ends, so a late job would still
  hold up the next release.
- The Mac starts after the release rather than beside it. Its files come a few
  minutes later than they could, and in return no Mac runner is spent on a
  commit whose release never happens.
- GitHub drops a job it finds no Mac for within 15 to 25 minutes; the first run
  lost three jobs of five that way. `release-macos-retry.yml` then runs the
  dropped jobs again, up to nine times, keeping what is done. Since 2026-12-26 it
  does so for `mobile.yml` too, up to four times. It leaves alone a
  job that ran and failed, and a release that a newer one has replaced: Macs
  are what is short, and the newest release needs them.
- The steps are shared, not copied: a bundle row is `bundle.yml`, called by both,
  and the Mac jobs of `ci.yml` reuse the other rows' steps. Pull requests and
  branches still run everything in one `ci` run.

## Consequences

- A fault only the Mac shows no longer stops a release. Windows, Linux and
  Android go out, and that version has no Mac build unless the run is repeated.
  `release-macos` staying red is the only sign.
- When releases follow each other quickly, an older one may never get its Mac
  build. The newest does.
- Between the two, a Mac client that checks for updates is told there is none:
  the manifest names no file for it, which the client has always read that way.
- `install.sh` on a Mac takes the newest stable release that has a `.dmg`.
- Two releases close together have two Mac runs side by side. The older one adds
  to its own release and leaves `beta.json` alone once a newer version is there.
