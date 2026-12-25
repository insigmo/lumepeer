# Release checklist (design doc §21)

Each line of §21 mapped to what actually enforces it, so "the checklist
passed" means something more specific than someone reading the design doc and
agreeing. Update this table when a line moves from manual to automated, not
the other way around.

| §21 line                                                                                                                             | Enforced by                                                                                                                                                                                                                                                                                                  | Status                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
|--------------------------------------------------------------------------------------------------------------------------------------|--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| Protocol golden vectors, fuzz corpus and interop tests pass                                                                          | `fuzz` job (`cargo check --manifest-path tests/fuzz/Cargo.toml`), `tests/integration/tests/protocol_golden.rs` replaying the corpus, `tests/interop/golden_vectors.txt`                                                                                                                                      | Automated, runs on every push/PR                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `cargo audit`, `cargo deny`, SBOM and signed artifact verification pass in release CI                                                | `supply-chain` job: `cargo audit`, `cargo deny check`, `cargo cyclonedx` uploaded as the `sbom` artifact; `apps/desktop/src-tauri/tauri.conf.json`'s `plugins.updater` block (Ed25519 keypair, `pubkey` set)                                                                                                 | Audit/deny/SBOM automated. Updater-artifact signing is configured (bundle-time): `.github/workflows/release.yml`'s `build` job passes `TAURI_SIGNING_PRIVATE_KEY`/`TAURI_SIGNING_PRIVATE_KEY_PASSWORD` from repo secrets to `tauri-action`, which signs artifacts with the Ed25519 key — **the secrets themselves still have to be created and added under repo Settings → Secrets before the first release run, or every platform build fails.** Runtime verification is now wired: `tauri-plugin-updater` is a dependency of `apps/desktop/src-tauri` and registered with `.plugin(...)` in `main.rs`, with `updater:default` granted in `capabilities/main.json`, so downloaded artifacts get checked against `pubkey` before install. There **is** now something to verify against: `bundle.createUpdaterArtifacts` is `true`, `.github/workflows/release.yml` passes `includeUpdaterJson: true` so each matrix row merges its platform entry into the release's `latest.json`, and the client resolves its endpoint per channel at check time from `config/default.toml`'s `[updates]` section (ADR 0042). `tauri.conf.json` keeps `endpoints: []` on purpose — a static list could not follow the channel. OS-level installer code signing (Windows Authenticode, Apple Developer ID + notarization) switches on by itself once its secrets exist (ADR 0176; the purchases are in `docs/release-readiness/OWNER-TODO.md`); until then Windows installers are unsigned and Mac bundles carry the self-signed certificate of ADR 0128. |
| No `unsafe` without `SAFETY:` rationale, test and owner review; no `unwrap`/`expect` on network, parse, keystore or permission paths | `unsafe_code = "deny"` at the workspace level (`Cargo.toml`), with narrow, commented `#![allow(unsafe_code)]` only in `crates/media` (the shared-memory ring of §11.3, the platform backends, `sas.rs`) and `crates/service` (the service dispatcher and its DACL'd pipe, ADR 0043); `clippy::unwrap_used`/`clippy::expect_used` at `"warn"` workspace-wide, promoted to a hard failure by `RUSTFLAGS: -D warnings` in `build` | Automated (clippy + lint config), still relies on `#[allow(...)]` review discipline for the intentional exceptions inside test files                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| User-visible consent, active-session indicator and immediate revoke work on every claimed host OS                                    | `crates/core`'s `SessionManager` (§8) plus the UI screens of phase 6: `apps/desktop/src/consent-dialog.ts`/`session-status.ts`, localized in `en`/`ar` (`apps/desktop/src/i18n.ts`), audited by `apps/desktop/src/accessibility.test.ts` (axe-core, 8/8 passing) and `apps/desktop/src/keyboard-nav.test.ts` | Implemented and tested for Linux/X11 (see ADR 0007/0008 for platform scope). Consent/revoke logic tested by `tests/integration/tests/consent_cycle.rs`, `error_matrix.rs`; the UI layer's accessibility and keyboard reachability are tested under jsdom, not a real browser — see ADR 0009 for what that does and does not cover                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| Privacy review confirms logs/telemetry carry no secret or content data                                                               | `crates/core`/`crates/net` structured logging follows §15's field allowlist by construction (no `NodeId`, ticket, IP, clipboard, filename, token or keystroke fields exist on the log call sites)                                                                                                            | `ci/check-log-secrets.py` in the `rustfmt` job refuses any log call whose fields or format arguments name a password, key, token, ticket, invite code, clipboard or keystroke (2026-12-03, no findings); the rest stays manual review                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| Security review confirms no unattended/hidden control                                                                                | `SessionManager` requires an explicit `ConsentGrant` before any capture or input path opens (§8, enforced in `crates/core` and exercised by `tests/integration/tests/consent_cycle.rs`)                                                                                                                      | Manual review before each release; the invariant itself is tested                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| Single controller with any number of guests (§8.2, ADR 0186) tested                                                                  | `tests/integration/tests/limits.rs`                                                                                                                                                                                                                                                                          | Automated                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| `MAX_PENDING_CONSENTS` queue overflow tested (§8.1, §14)                                                                             | `tests/integration/tests/limits.rs`, `tests/integration/tests/error_matrix.rs`                                                                                                                                                                                                                               | Automated                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| Third-party penetration test (§19 phase 6)                                                                                           | Not run — no independent human tester or vendor engagement exists for this repository. Task 7's security-review pass over the codebase substitutes for it, imperfectly; see ADR 0009's penetration-test decision and "Security review outcome" section                                                       | **Not equivalent to a pentest, tracked as an open gap.** Findings recorded in ADR 0009's "Security review outcome" section (Task 7 complete, no high/critical findings)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |

## Performance and resource budgets (§15, referenced by §21 via §19 phase 5)

`ci/resource-budget.yml` holds the thresholds. `tests/integration/tests/resource_budget.rs`
measures the sandboxed decoder worker's own RSS against the `active_extra_rss_mib`
gate. The `resource-budget` CI job that ran it — disabled (`if: false`)
because no `[self-hosted, lumepeer-reference]` runner is registered against
this repository — went out of `ci.yml` with the build matrix in `eb90617`
(2026-09-17); the matrix is back, the job is not, since it would only be
skipped. Its body is in `git show eb90617 -- .github/workflows/ci.yml`. See
`docs/adr/0008-phase-5-resource-and-security-gates.md` for why, and what it
would take to turn it on. Until then, this line of §21/§19 is **not** a real
release gate: it is tooling that runs the moment the hardware exists.

## Release pipeline

`.github/workflows/release.yml` builds and publishes on every push to
`master` that changes more than documentation, on a manual `v*` tag push and
on `workflow_dispatch`. It covers Windows, Linux and Android; the Mac follows
in a run of its own (step 5; ADR 0210). Its jobs run in this order, and each
needs the one before it:

1. `guard` skips the workflow's own version-bump commit.
2. `ci` runs `.github/workflows/ci.yml` without its Mac jobs on the same
   commit (`workflow_call`): rustfmt; the `build` matrix, which runs
   `cargo clippy --workspace --all-targets -- -D warnings` and
   `cargo test --workspace` on `ubuntu-26.04` and `windows-latest`; the Linux
   media backends under Xvfb; the UI suite and IPC contract; the fuzz targets build; and `cargo audit`, `cargo deny check`
   and the SBOM.
3. `version` needs `ci`, so a red or cancelled CI skips it, and with it
   everything below: no tag, no version commit, no release. It computes the
   next patch tag from the highest existing `v*` tag (or takes the bump type
   from `workflow_dispatch`, or the tag as-is on a manual `v*` push), writes
   it into `Cargo.toml` / `apps/desktop/package.json` /
   `apps/desktop/src-tauri/tauri.conf.json`, commits as
   `beta <qwantone@gmail.com>` and pushes the commit + tag with the default
   `GITHUB_TOKEN` (no PAT needed — GitHub does not let that token's own
   pushes retrigger workflows, so this can't loop).
4. `build` runs the platform matrix — Linux amd64/arm64 (`.deb` + `.rpm`,
   `tauri.conf.json`'s `bundle.targets = "all"`) and Windows amd64/arm64 (NSIS +
   MSI), through `.github/workflows/bundle.yml`; `publish` puts the files on
   that tag's GitHub Release, and `manifest`, `beta-manifest` and
   `release-notes` follow it.
5. `macos` starts `.github/workflows/release-macos.yml` on the published tag.
   That run does the Mac half of `ci.yml`, builds arm64 and x86-64 (`.dmg`),
   and only when both are green adds the files to the release, their entries
   to `latest.json` and `beta.json`, and the links to the downloads table.

When GitHub has no Mac free, it drops the job after a while;
`release-macos-retry.yml` runs such jobs again by itself, for the newest
release only. A Mac run that stays red leaves the release without a Mac build
and stops nothing else: look at `gh run list --workflow release-macos.yml` after a release. To try
again on the same tag, re-run its failed jobs or start it by hand:
`gh workflow run release-macos.yml -f tag=vX.Y.Z`.

`install.sh` / `install.ps1` at the repo root pull the matching asset from
the latest (or a pinned) release and install it with the platform's native
package manager.

A push that changes only `docs/**` or `*.md` files starts no release
(`paths-ignore`): every client would download and install a version whose app
is byte-for-byte the previous one. The change goes out with the next push
that touches code. GitHub does not evaluate `paths-ignore` for tag pushes, so
a `v*` tag always releases.

`ci.yml` runs on its own for pull requests, pushes to any branch but `master`
and manual runs. A push to `master` runs it only inside `release.yml`, so its
results for a `master` commit are in that commit's `release` run
(`gh run list --branch master --workflow release.yml`), as jobs named
`ci / …`, and its Mac results in the `release-macos` run of the tag. A
docs-only push to `master` runs neither.

Windows/Linux ARM64 build **natively** on GitHub's `windows-11-arm` /
`ubuntu-26.04-arm` hosted runners, not cross-compiled, so no extra linker
setup is needed for those legs.

### What CI does not cover

- **A whole session between two running apps.** The `e2e` job (two debug
  builds of the app on one Xvfb display, paired over real iroh and QUIC and
  driven by tauri-pilot through `e2e/ci-stand.sh`) was removed together with
  ADR 0036 in `ab90e8e` (2026-08-30) and is not back: it needs WebKitGTK's
  sandbox working under Xvfb on a hosted runner, two full desktop builds and
  the pilot bridge, and the script has not been run since. Before a release a
  session is checked by hand on real machines with `e2e/matrix`.
- **The shipped media features of Windows and macOS.** The `build` matrix
  uses default features plus what `--workspace` unifies in, so
  `capture-windows`, `encode-mf`, `encode-mf-zero-copy` and
  `encode-videotoolbox` are compiled only by `release.yml`'s `build` rows —
  never linted, never tested. Linux's shipped set is linted and tested by the
  `media` job.
- **Elevation.** GitHub's Windows runner is elevated and this repository's
  development machines usually are not, so a Windows test over a DACL'd
  kernel object can pass in one place and fail in the other.
- **The encode loop's pacing on macOS.** The three wall-clock pacing tests in
  `crates/runtime/src/view.rs` (ADR 0136, 0139, 0144) are `#[ignore]`d in the
  parallel run, where a loaded machine starves them, and run alone in a step
  of their own on Linux and Windows. Not on macOS: on GitHub's macOS runner a
  14.7 ms `std::thread::sleep` took about 30 ms even with nothing else
  running, so a 60 fps loop measured 31 fps. Whether a Mac host's encode loop
  is held back the same way when the app is in the background (timer
  coalescing, App Nap) is not known; on a real Mac run them with
  `cargo test -p lumepeer-runtime --lib -- --ignored --test-threads=1 view::tests::`.
  The macOS row also runs the workspace tests one at a time (see `ci.yml`).


## Updates and autostart (ADR 0042)

Neither has an automated gate: both are properties of an *installed* client,
and this repository has no runner that installs one. These are the manual
steps, and what "checked" means for each.

### Before the first signed release

- [ ] `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`
      exist under repo Settings → Secrets, and the private key is the pair of
      the `pubkey` in `apps/desktop/src-tauri/tauri.conf.json`. Without them
      every platform build fails; with the *wrong* pair every build succeeds
      and every client refuses the update, which is the more expensive
      mistake. The private key lives only in the secret store — never in the
      repository, never in a config file.

### Code signing of the bundles (ADR 0176)

Separate from the updater key above: these are what Windows SmartScreen and
macOS Gatekeeper look at. Both switch on by themselves once their secrets
exist; `docs/release-readiness/OWNER-TODO.md` says how to get them.

- [ ] Windows: the `build (windows-*)` rows log "Authenticode via …" in
      "Set up Windows code signing", and "Check the Windows signatures" is
      green — it unpacks the MSI and verifies the app, each sidecar and both
      installers with `signtool verify /pa`. A row that logs the
      "No Windows code signing secrets" notice shipped unsigned.
- [ ] Windows: download the `-setup.exe` from the release page on a machine
      that never ran Lumepeer. The file's Properties → Digital Signatures tab
      names the holder; SmartScreen may still warn for a new certificate
      until it has built a reputation.
- [ ] macOS: the "Check the macOS signature" step prints
      `authority=Developer ID Application: …` and, with the notary key set,
      `stapler validate` and `spctl` pass. The first update from a
      self-signed build asks for Screen Recording and Accessibility once more;
      later updates keep the grant.

### Every release

- [ ] The release carries `latest.json` alongside the bundles, and its
      `platforms` map holds an entry per built target with a `signature`: the
      `darwin-*` ones once the `release-macos` run of the tag is green.
- [ ] Install the **previous** version from its own release, then run
      "Check for updates" in the client: it offers the new version, installs
      it, and the restarted client reports the new version.
- [ ] Deliberately break it once per key rotation: edit the `signature` of one
      platform entry in a copy of `latest.json`, point a test client at it
      (`[updates] manifest_base_url`), and confirm the install is **refused**.
      A client that installs an artifact whose signature does not verify is a
      release blocker, not a bug report. There must be no fallback to an
      unsigned artifact on any network error.
- [ ] Update **over** an installed copy on each platform, not only a clean
      install: the previous version's settings, keystore entries and audit log
      survive it.

### Beta channel

- [ ] A run dispatched with `channel = beta` marks the GitHub release as a
      prerelease and republishes the manifest to the rolling `beta` release.
- [ ] A stable release from a push to `master` republishes its manifest to the
      rolling `beta` release too, so a client on `channel = "beta"` is offered
      it.
- [ ] A client left on `channel = "stable"` is **not** offered that build.
      This is the check that matters: GitHub's `/releases/latest` redirect
      skips prereleases, and if it ever stops doing so, stable clients start
      taking betas silently.

### Autostart

- [ ] Turning the switch on creates the entry, on each platform:
      `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` (Windows),
      `~/Library/LaunchAgents/io.insigmo.lumepeer.plist` (macOS),
      `~/.config/autostart/io.insigmo.lumepeer.desktop` (Linux).
- [ ] Signing out and back in starts the client — and it starts **waiting for
      consent**, with no session and no grant. An autostarted client that
      admits anyone is the failure this feature must not have.
- [ ] Turning the switch off **removes** the entry. Not disabled, not blanked:
      absent.
- [ ] Uninstalling removes the entry too, on each platform.

### Installers

- [ ] Install and uninstall on all three platforms.
- [ ] Uninstall leaves no startup entry behind (above), and says what it does
      with the per-user data directory rather than silently keeping or
      silently deleting the audit log and recordings.

### The Ctrl+Alt+Del helper service (ADR 0043)

No automated gate, and deliberately none: installing it registers a
`LocalSystem` service on whatever machine runs the check.

- [ ] `lumepeer-service.exe` is in the installed directory, next to
      `lumepeer-desktop.exe`. Without it the panel shows nothing at all, which
      looks the same as "not supported here".
- [ ] Install from the panel: Windows raises its administrator prompt, and
      afterwards `sc query LumepeerHelper` reports `RUNNING`.
- [ ] With the helper running and the client started **unelevated**, the guest
      toolbar's Ctrl+Alt+Del reaches the host's secure desktop. This is the
      whole reason the service exists; if it does not work here it is not a bug
      report, it is the feature missing.
- [ ] Stop the service (`sc stop LumepeerHelper`) and press it again: the
      client falls back to its in-process path and answers honestly — a
      `SasAck(false)` on an unelevated client, not a silent success.
- [ ] Remove from the same panel: the prompt appears, the service is gone from
      `services.msc`, and the app keeps working.
- [ ] Uninstalling the app removes the service too, or says it did not.
- [ ] The pipe is not reachable from a non-interactive logon. Check it once per
      release with a scheduled task running as a different user: opening
      `\\.\pipe\lumepeer-service` must fail with access denied, not connect.

### Full local control: elevated client and secure-desktop input (ADR 0057)

No automated gate: these need a real elevated app, a live UAC prompt, and a
second machine. All manual, once per release.

- [ ] With a guest holding `input`, open `services.msc` (or `regedit`) on the
      host and have the guest click a control inside it — the click lands.
      Since ADR 0169 that click comes from the `LocalSystem` session host, not
      an elevated client (see the next section).
- [ ] `secure_desktop_input` is off for every role: connect a guest at
      **full control** and confirm the "Allow controlling the admin prompt"
      switch starts off. No role turns it on.
- [ ] With the helper installed, the switch on, and a UAC prompt up on the
      host: the guest clicks `Yes`/`No` on the prompt and it is answered. This
      is the whole secure-desktop-input feature; the worker runs as
      `LocalSystem` on `Winlogon` for the one event, then exits.
- [ ] Turn the switch off mid-prompt: the guest's next click on the secure
      desktop is a no-op (the actor re-reads the grant per event). Turn it back
      on: clicks land again.
- [ ] With the helper **not** installed, or the switch off, the guest sees ADR
      0056's honest "respond to it there" message and the picture, and nothing
      the guest does reaches the prompt — the ADR 0011/0056 fallback is intact.

### The client runs unelevated; the session host hosts (ADR 0169)

Needs the NSIS build installed on a Windows host with the service running, a
second machine as the guest, a standard (non-administrator) account on the
host, and a host you can reboot. All manual, once per release; a log of both
sides and a screenshot for each.

- [ ] Launching `lumepeer-desktop.exe` raises **no** UAC prompt. Process
      Explorer (or `whoami /groups` from a shell the client starts) shows
      Medium integrity, and `lumepeer-desktop.exe --session-host` runs as
      `SYSTEM` in the console session.
- [ ] A file dragged from Explorer onto the client window is taken.
- [ ] A guest clicks inside `services.msc` and `regedit` on the host.
- [ ] A guest types into a `VMware` guest on the host: Ctrl+V pastes,
      Ctrl+Alt releases the grab.
- [ ] A guest answers a UAC prompt with `secure_desktop_input` on; with it off
      the same click does nothing.
- [ ] A guest sends Ctrl+Alt+Del.
- [ ] Reboot the host: the guest reaches the logon screen (logon host), signs
      in, and redials into the session host **with the same identity** — the
      saved entry connects without a new invite.
- [ ] Consent is a system `TaskDialog` from the session host; a
      medium-integrity `SendInput` probe cannot press it.
- [ ] A shell the guest opens runs as the signed-in person at Medium
      integrity, never as `SYSTEM`.
- [ ] An update installs with nobody at the host: the session host downloads,
      verifies and runs the installer, and the guest redials into the new
      version.
- [ ] Guests that saved this host before the update connect without a new
      invite.
- [ ] Standard account: the client starts without an administrator's
      password, and the machine is reachable from a guest.
- [ ] Stop the service (`sc stop LumepeerHelper`): the client says this
      computer cannot be reached and offers **Start the service**; pressing it
      raises one UAC prompt, and after it the machine is reachable again.
- [ ] The ADR 0140 logon task `\Lumepeer\Autostart-<user>` is gone after the
      first start of the new build, and the tray starts from the per-user
      `Run` key at sign-in.

### Hosting the sign-in screen (ADR 0126)

Needs a host you can reboot and a second machine as the guest. The host has a
device password set and a full-control unattended role; "Also at the Windows
sign-in screen" is then on by itself (ADR 0133).

- [ ] Reboot the host. Before anybody signs in,
      `%ProgramData%\Lumepeer\logs\lumepeer-logon-host.log` says "hosting the
      logon screen", and the guest's saved host connects with the remembered
      device password.
- [ ] The guest sees the sign-in screen, moves the pointer, types the Windows
      password and signs in. The audit log records an `EmptyMachineLogin`.
- [ ] At sign-in the logon host leaves ("handing the machine over to the
      client guests=1"), the service log says "started the owner's client for
      the guest who signed in (ADR 0164)", and the guest's view window stays
      open and shows the desktop again within a few seconds. Do this once
      with autostart off: the client must still start.
- [ ] Sign in at the machine itself with no guest connected and autostart
      off: no client starts (ADR 0164 §2).
- [ ] With the checkbox off, or with no device password, the logon host log
      says so and nothing listens; the helper does not relaunch it until the
      console changes.
- [ ] Sign out: the logon host comes back and the guest can connect again.
- [ ] A guest whose unattended role is view-only sees the sign-in screen and
      cannot type into it.

### Hosting the sign-in screen on Linux and macOS (ADR 0151)

None of this has run. On Linux the package installs and enables
`lumepeer-logon.service`; the owner ticks "Also at the sign-in screen" from the
settings panel, which enrols their credentials with the supervisor.

- [ ] **Linux, X11 greeter** (LightDM, SDDM-on-X11, or GDM forced to Xorg).
      With the box ticked, reboot. Before anybody signs in,
      `/var/log/lumepeer/lumepeer-logon-host.log` says "hosting the sign-in
      screen" and the guest's saved host connects with the device password.
      The guest sees the greeter, moves the pointer, types the password and
      signs in. At sign-in the host is stopped and the guest reconnects to the
      client within a few seconds.
- [ ] **Linux, GNOME/Wayland greeter (the known gap).** Same steps: expect the
      guest to connect but get **no picture** (the guest is told there is no
      capture backend). This confirms the X11 path works and the Wayland
      greeter still needs the Mutter ScreenCast backend — not a regression.
- [ ] **Linux, SSH login present.** With somebody logged in over SSH only (no
      graphical session), the supervisor still hosts the greeter — an SSH login
      must not count as "the owner is here".
- [ ] **Linux, withdraw.** Untick the box: `logon_screen` reads false,
      `/var/lib/lumepeer/secrets` is gone, and nothing is hosted after a reboot.
- [ ] **Linux, uninstall.** Removing the package stops and deletes
      `lumepeer-logon.service`; an upgrade leaves it running.
- [ ] **macOS.** Install the LaunchWindow agent from
      `packaging/macos-loginwindow-agent.plist` (fill in the owner's keystore
      dir, copy to `/Library/LaunchAgents`, `chown root:wheel`). Sign out.
      Check `/Library/Logs/Lumepeer/logon-agent.log`: does the host start, does
      ScreenCaptureKit produce a frame of the login window on this macOS
      version, and can a full-control guest type the password? If capture or
      input is refused pre-login, record it — it decides whether the
      agent+privileged-helper split (ADR 0151 "Not done") is needed.

### Locked and signed-out hosts (ADR 0133)

A Windows host with a device password, and a full-control guest on another
machine.

- [ ] Lock the host (Win+L) during a session. The guest sees the lock screen,
      clicks it, types the Windows password and gets the desktop back. The
      service log has one "performed one event" line per click and key.
- [ ] Break the guest's network for ~20 s while the host is locked, then
      restore it. The session resumes and the lock screen is on the guest
      again; the host log does not say "this platform cannot capture".
- [ ] While a guest is connected, `powercfg /requests` (elevated) lists
      Lumepeer under SYSTEM; after the guest leaves it does not.
- [ ] Set a device password on a fresh install: the "Also at the Windows
      sign-in screen" box is ticked without touching it. Untick it, restart
      the client: it stays unticked.

### A host that moves (ADR 0134)

A guest and a host on different networks, on the obfuscated transport, with
the tailnet blocked for lumepeer on the host (the firewall rule in the
project notes). Everything here is about the session *not* reconnecting.

- [ ] Leave a full-control session open for 30 minutes on `beta`. The guest
      log has no "waiting for its session to come back". If it has "the host
      is talking from another address: following it there", the view did not
      freeze across it.
- [ ] Move the host to another uplink mid-session (e.g. switch it from Wi-Fi
      to a phone hotspot). The picture freezes for at most a few seconds and
      carries on with no reconnect banner.
- [ ] Move the guest to another uplink mid-session. Same result; the guest
      log shows "the host went quiet: knocked again" if the host's NAT had to
      be reopened.

### The guest decodes for itself (ADR 0058, ADR 0059)

The whole picture path changed, and the part that cannot be gated
automatically is the part that needs two machines and a pair of eyes.

- [ ] Open a session and watch the view window's console: it must not be
      polling `view_next_frame`. A Chromium-based `WebView2` guest takes the
      bitstream path, and the giveaway on the *host* is that no
      `lumepeer-decoder-worker` process exists for the session — the worker is
      the fallback now, and starting one means the probe said no.
- [ ] Move a window on the host and watch it on the guest. The lag is the
      thing being fixed; it should read as a live screen, not as a screen
      being described.
- [ ] Text is legible at 1:1. The encoder now asks for High profile with
      CABAC, so a session that looks softer than before is a regression, not a
      link.
- [ ] Pull the network for a few seconds and put it back. The picture recovers
      without a reload: the redial raises the desync flag, the window resets
      its decoder and asks for an intra frame. A window that comes back as
      coloured smears means the desync flag is not reaching it.
- [ ] Start a recording mid-session and stop it. The container holds the same
      bitstream the guest saw — the writer task records the frame it wrote, so
      a recording that is short of frames means the two diverged.
- [ ] Change the host's screen resolution mid-session. The guest's canvas
      follows on the next keyframe (the decoder reconfigures from the new SPS).
- [ ] On a guest whose webview has no `VideoDecoder` — a Linux build on an
      older WebKitGTK — the session still works, through the worker and the
      RGBA path, unchanged.
