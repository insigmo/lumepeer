# ADR 0176 — Code signing switches on with its secrets

Status: accepted
Date: 2026-12-03

Batch 09 of `docs/release-readiness/`, item 3: Authenticode for Windows and a
Developer ID for macOS. Both need a purchase only the owner can make; this ADR
makes everything else ready so that adding the secrets is the whole job.

## Context

Windows installers have shipped unsigned since v0.0.1: SmartScreen shows
"Windows protected your PC" with the publisher "Unknown", and some corporate
policies refuse to run them at all. Mac bundles are signed by the fixed
self-signed certificate of ADR 0128, which keeps the TCC grants across
updates but which Gatekeeper calls an unidentified developer.

Neither certificate can be bought by an agent. The owner should only have to
buy one, put what it yields into the repository's secrets, and push.

## Decisions

### 1. Windows: two providers, picked by which secrets exist

Code signing certificates are sold only on hardware tokens or as cloud
signing since 2023, and a token cannot be plugged into a GitHub runner. Two
cloud services cover the owner's possible situations:

- **Azure Artifact Signing** (formerly Trusted Signing), for an organisation
  with three years of history or for an individual where Microsoft offers it;
  the cheapest and Microsoft's own route. Secrets `AZURE_TENANT_ID`,
  `AZURE_CLIENT_ID`, `AZURE_CLIENT_SECRET`, `AZURE_SIGNING_ENDPOINT`,
  `AZURE_SIGNING_ACCOUNT`, `AZURE_SIGNING_PROFILE`. `signtool` signs through
  the `Microsoft.ArtifactSigning.Client` dlib (pinned to 1.0.128, fetched from
  nuget.org) with the account and profile in a metadata file, timestamped by
  `timestamp.acs.microsoft.com`.
- **SSL.com eSigner**, which sells OV and EV certificates to individuals.
  Secrets `ES_USERNAME`, `ES_PASSWORD`, `ES_TOTP_SECRET` and, for an account
  with several certificates, `ES_CREDENTIAL_ID`. SSL.com's `CodeSignTool`
  (v1.3.0, the release its own action pins; the Windows zip carries Java)
  signs into a scratch directory and the result replaces the original.

`ci/setup-windows-signing.ps1` runs on the Windows rows before the build. With
neither set it prints a notice and changes nothing. With one it fetches the
tool, records the provider in the job's environment and merges a
`bundle.windows.signCommand` into the release-only Tauri config of ADR 0175
(`apps/desktop/src-tauri/legal/tauri.legal.json`, already passed with
`--config`). Tauri then calls `ci/sign-windows.ps1 <file>` for the app, every
sidecar, the NSIS uninstaller and both installers.

The Arm row uses the x64 `signtool` and dlib under emulation; the dlib has no
Arm64 build.

### 2. Windows: the row proves it

"Check the Windows signatures" runs only on a signing row. It unpacks the MSI
with an administrative install (which only extracts), requires the app and
the three sidecars in it, and runs `signtool verify /pa` on each of them and
on both installers. A build that signed some files and not others fails here
rather than on a customer's machine.

### 3. macOS: the Developer ID takes over from the self-signed certificate

`ci/import-macos-signing-cert.sh` imports `APPLE_DEVELOPER_ID_P12` /
`APPLE_DEVELOPER_ID_P12_PASSWORD` when they exist, with Apple's Developer ID
G2 intermediate next to it, and otherwise the self-signed pair as before. With
`APPLE_API_ISSUER`, `APPLE_API_KEY` (the key ID) and `APPLE_API_KEY_P8` (the
`.p8` as downloaded, or base64) it also writes the key to a file and hands
Tauri `APPLE_API_ISSUER`, `APPLE_API_KEY` and `APPLE_API_KEY_PATH`, which make
it notarize and staple. Tauri already signs with the hardened runtime and a
secure timestamp, and the entitlements hold nothing notarization rejects.

`ci/check-macos-signature.sh` additionally requires a `Developer ID
Application:` authority on such a row, and `stapler validate` plus `spctl
--assess` when it was notarized.

The switch changes the bundle's designated requirement once. Every Mac then
asks for Screen Recording and Accessibility again after that one update;
later updates keep the grants, as with ADR 0128.

### 4. Nothing secret is printed

The scripts never echo a secret; the SSL.com path masks the password in the
error it throws, and GitHub masks secrets in logs as well.

## Consequences

- Until the owner buys a certificate, every row builds exactly as before.
- After, nothing else changes: no workflow edit, no new step to switch on.
- `docs/release-readiness/OWNER-TODO.md` lists the purchases and the secret
  names; `docs/release-checklist.md` lists what to look at in the first
  signed run.

## Verification

Locally with Windows PowerShell 5.1: the setup script without secrets (notice,
exit 0); with dummy Azure secrets it downloaded the client package, found the
x64 `signtool` and dlib, wrote the metadata and merged the signCommand into
the config. The signing itself, the MSI check and the Developer ID path can
only run with real credentials; they are listed in the release checklist.
