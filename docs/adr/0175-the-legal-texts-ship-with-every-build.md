# ADR 0175 — The legal texts ship with every build

Status: accepted; plans and licences amended by [ADR 0186](0186-lumepeer-is-free-with-voluntary-donations.md)
Date: 2026-12-03

Batch 09 of `docs/release-readiness/`, items 1 and 2: the owner's decisions of
2026-11-08 (closed licence, EULA and privacy policy, free plan of two hours a
day, paid licence for four devices).

## Context

Until now the repository had no `LICENSE`, no `license` field in any manifest,
no end user licence agreement and no privacy policy; the README said "see the
repository for license information". The installers showed no terms, and
nothing in the app said under which terms it runs, what it sends where, or
which third-party code it carries — although libaom (BSD-2-Clause plus the
AOMedia patent licence) and libopus (BSD-3-Clause) require their notices in
every binary distribution.

The rights holder's legal name, address, contact e-mail, governing law and
the country where the own servers will run are not known to the agent, and
the owner wants to fill them in once without involving anyone.

## Decisions

### 1. Closed licence, stated everywhere a tool reads it

`LICENSE` says "all rights reserved" and points at the EULA. The workspace
declares `license = "LicenseRef-Lumepeer-Proprietary"` and every member
inherits it, except `lumepeer-aom-sys`, which keeps libaom's licence.
`apps/desktop/package.json` is `"license": "UNLICENSED"` and stays private.
`tauri.conf.json` names the licence `Proprietary` for the Linux packages.
`cargo deny` ignores private crates already, and the SBOM carries the
`LicenseRef`.

### 2. Full texts, in English and Russian, in `legal/`

`legal/eula.{en,ru}.md` and `legal/privacy.{en,ru}.md` are complete documents,
not summaries: definitions, subject, grant and restrictions, the two plans
exactly as the code enforces them (`FREE_DAILY_LIMIT_SECS`,
`MAX_DEVICES_PER_LICENSE`, `LICENSE_CHECK_INTERVAL_SECS`,
`LICENSE_OFFLINE_GRACE_SECS`), remote access only with the consent of the
host's owner or user, disclaimer, limitation of liability with consumer
carve-outs, termination, governing law, contacts. The privacy policy follows
GDPR Art. 13/14 and 152-FZ, and its data flows were taken from the code, not
from ADRs: the iroh relay (own or n0's), n0's address lookup
(`presets::N0`), the BitTorrent Mainline DHT record that maps a node ID to its
current IP addresses (ADR 0113, `AddrFilter::unfiltered`), the eight Nostr
relays (`SIGNAL_RELAYS`, ephemeral sealed events), the five public STUN
servers (`obfuscated_endpoint.rs`), GitHub for updates, the licence broker's
tables (`services/broker/migrations`), and the local log (7 days / 100 MiB),
audit log (30 days) and stores.

Retention promises the policy makes that the code did not keep yet are kept
by ADR 0177 (the broker deletes devices of licences that ended a year ago).

The texts are drafted to read as real legal documents; they are not reviewed
by a lawyer, and `docs/release-readiness/OWNER-TODO.md` says so.

### 3. One file of party details, filled in at build time

`legal/legal.json` holds every value the texts need from the owner — holder,
address, e-mail, governing-law country, server country — as bracketed
placeholders, plus the effective date. `ci/render-legal.mjs` substitutes
them (`{{key}}`; an unknown key fails, a placeholder left in legal.json only
warns) and writes, never into git:

- `apps/desktop/public/legal/` — the four texts, `meta.json` and
  `third-party-notices.txt`, which Vite copies next to the pages;
- `apps/desktop/src-tauri/legal/EULA.rtf` — `bundle.licenseFile`, the page
  both installers show;
- `apps/desktop/src-tauri/legal/tauri.legal.json` — `bundle.copyright`,
  merged into release builds with `--config`.

`npm run build` (Tauri's `beforeBuildCommand`) runs it, so a local
`tauri build` and the release build ship the same texts; `npm run dev` runs it
without the notices. The `ui` CI job runs `--check`.

### 4. The installer licence is an ASCII RTF

Tauri passes a `.rtf` licence file to WiX as-is, but wraps a `.txt` in an
RTF with `\ansicpg1252`, which turns the Russian text into mojibake. The NSIS
bundler writes the file with a UTF-8 BOM in front; makensis positions after a
BOM before it tests for `{\rtf` (`CEXEBuild::LoadLicenseFile`). So the renderer
emits RTF whose every non-ASCII character is `\uN?`: the same bytes read
correctly in the MSI and in the NSIS installer. Checked by parsing the file
with the Windows RichEdit control.

### 5. Third-party notices are generated, not maintained

From `cargo metadata` the renderer walks the normal (not build or dev)
dependencies of the four shipped binaries — the app, the decoder worker, the
helper service and the terminal worker — filtered to the build's target when
Tauri names one, and from `package.json` the production npm dependencies. For
each package it reproduces the licence, copying, notice and patent files of
the package and of code it vendors (three levels down: `opus/COPYING`,
`libaom/LICENSE`, `libaom/PATENTS`, SQLite's, ring's …). Identical texts are
printed once with the packages that carry them; a package with no file is
pointed at a standard text of its licence found elsewhere in the tree. The
file is about 1.2 MB and nobody edits it.

### 6. About shows all three

About gains a Legal group: the copyright line from `meta.json` and the
agreement, the policy and the notices, each opened in a bounded reader inside
the group. Russian reads the Russian texts, every other locale the English
ones (the notices are English everywhere). The markdown subset is rendered
straight into lit-html templates — text nodes only, no `innerHTML`. A build
without the rendered folder says the document is not part of it.

## Consequences

- The owner fills in `legal/legal.json` once; every later build carries the
  details into the installer, About and the copyright of the binaries.
- Until then every shipped text shows the bracketed placeholders, and the
  release build warns.
- A dependency change needs nothing: the notices follow `Cargo.lock`.
- New `legal.*` keys exist in all 13 locales.

## Verification

`apps/desktop/src/legal-panel.test.ts` (list, copyright, reader, language,
missing build, dev-server index page, no markup injection, every locale);
`node ci/render-legal.mjs` locally (757 crates, 12 npm packages) and
`--check`; the RTF parsed by RichEdit with the Russian part intact; About
checked in the browser pane.
