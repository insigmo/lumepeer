#!/usr/bin/env bash
# Puts the macOS release signing identity where codesign finds it and hands it
# to the Tauri build (ADR 0128).
#
#     P12=<base64 .p12> P12_PASSWORD=<password> bash ci/import-macos-signing-cert.sh
#     DEVELOPER_ID_P12=<base64 .p12> DEVELOPER_ID_P12_PASSWORD=<password> #       bash ci/import-macos-signing-cert.sh
#
# Two identities, the second winning when its secrets are set (ADR 0176):
#
#   Developer ID  An "Developer ID Application" certificate from the Apple
#                 Developer Program (APPLE_DEVELOPER_ID_P12 and
#                 APPLE_DEVELOPER_ID_P12_PASSWORD). Gatekeeper opens such a
#                 bundle without the "unidentified developer" refusal, and
#                 with APPLE_API_ISSUER, APPLE_API_KEY and APPLE_API_KEY_P8 set
#                 Tauri also notarizes and staples it.
#   self-signed   The fixed certificate of ADR 0128 (MACOS_SIGNING_P12 and
#                 MACOS_SIGNING_P12_PASSWORD), until the owner buys the above.
#
# The certificate is self-signed and fixed: what matters is that every release
# is signed by the same one, because macOS files a Screen Recording or
# Accessibility grant against the bundle's designated requirement (identifier
# + certificate). tauri-macos-sign imports APPLE_CERTIFICATE only when the
# certificate is named like one of Apple's, so the keychain is set up here and
# Tauri gets the identity by hash through APPLE_SIGNING_IDENTITY instead.
set -euo pipefail

KIND=self-signed
if [[ -n "${DEVELOPER_ID_P12:-}" && -n "${DEVELOPER_ID_P12_PASSWORD:-}" ]]; then
  # Switching from the self-signed certificate changes the designated
  # requirement, so every Mac asks for Screen Recording and Accessibility once
  # more after the first Developer ID update; after that they hold again.
  KIND=developer-id
  P12="${DEVELOPER_ID_P12}"
  P12_PASSWORD="${DEVELOPER_ID_P12_PASSWORD}"
fi

if [[ -z "${P12:-}" || -z "${P12_PASSWORD:-}" ]]; then
  echo "::error::MACOS_SIGNING_P12 / MACOS_SIGNING_P12_PASSWORD are not set; an unsigned Mac build loses its Screen Recording grant on every update (ADR 0128)" >&2
  exit 1
fi

SCRATCH="${RUNNER_TEMP:-${TMPDIR:-/tmp}}"
KEYCHAIN="${SCRATCH}/lumepeer-signing.keychain-db"
KEYCHAIN_PASSWORD="$(openssl rand -hex 16)"
# `security import` goes by the file name unless told the format, and a name
# without .p12 is "Unknown format in import". Both, to be sure.
P12_FILE="${SCRATCH}/lumepeer-signing.p12"
trap 'rm -f "${P12_FILE}"' EXIT

printf '%s' "${P12}" | tr -d ' \r\n' | base64 --decode > "${P12_FILE}"
echo "certificate bundle: $(wc -c < "${P12_FILE}" | tr -d ' ') bytes"
security create-keychain -p "${KEYCHAIN_PASSWORD}" "${KEYCHAIN}"
security set-keychain-settings -lut 21600 "${KEYCHAIN}"
security unlock-keychain -p "${KEYCHAIN_PASSWORD}" "${KEYCHAIN}"
security import "${P12_FILE}" -f pkcs12 -k "${KEYCHAIN}" -P "${P12_PASSWORD}" -T /usr/bin/codesign
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "${KEYCHAIN_PASSWORD}" "${KEYCHAIN}" >/dev/null

if [[ "${KIND}" == developer-id ]]; then
  # A .p12 exported from Keychain Access usually carries the leaf alone; the
  # signature needs the intermediate next to it to chain to Apple's root.
  CA="${SCRATCH}/DeveloperIDG2CA.cer"
  curl -fsSL --retry 3 -o "${CA}" https://www.apple.com/certificateauthority/DeveloperIDG2CA.cer
  security import "${CA}" -k "${KEYCHAIN}" -T /usr/bin/codesign || true
fi

# codesign looks for an identity only in the search list.
EXISTING=()
while IFS= read -r LINE; do
  LINE="${LINE#"${LINE%%[![:space:]]*}"}"
  LINE="${LINE//\"/}"
  [[ -n "${LINE}" ]] && EXISTING+=("${LINE}")
done < <(security list-keychains -d user)
security list-keychains -d user -s "${KEYCHAIN}" "${EXISTING[@]}"

# Self-signed means untrusted, so `find-identity -v` would list nothing.
IDENTITY="$(security find-identity -p codesigning "${KEYCHAIN}" | sed -n 's/^ *1) \([0-9A-F]\{40\}\) .*/\1/p')"
if [[ -z "${IDENTITY}" ]]; then
  echo "::error::MACOS_SIGNING_P12 holds no code-signing identity" >&2
  security find-identity -p codesigning "${KEYCHAIN}" >&2
  exit 1
fi

echo "Signing identity ${IDENTITY} (${KIND})"
if [[ -n "${GITHUB_ENV:-}" ]]; then
  echo "APPLE_SIGNING_IDENTITY=${IDENTITY}" >> "${GITHUB_ENV}"
  echo "LUMEPEER_MACOS_SIGNING=${KIND}" >> "${GITHUB_ENV}"
fi

# Notarization: Tauri submits the bundle to Apple's notary service and staples
# the ticket when it finds an App Store Connect API key in its environment.
# Only a Developer ID signature can be notarized.
if [[ "${KIND}" == developer-id && -n "${API_KEY_P8:-}" && -n "${API_KEY_ID:-}" && -n "${API_ISSUER:-}" ]]; then
  KEY_FILE="${SCRATCH}/AuthKey_${API_KEY_ID}.p8"
  # The secret may hold the .p8 as it was downloaded or base64-encoded.
  if [[ "${API_KEY_P8}" == *"BEGIN PRIVATE KEY"* ]]; then
    printf '%s\n' "${API_KEY_P8}" > "${KEY_FILE}"
  else
    printf '%s' "${API_KEY_P8}" | tr -d ' \r\n' | base64 --decode > "${KEY_FILE}"
  fi
  chmod 600 "${KEY_FILE}"
  echo "Notarizing with App Store Connect key ${API_KEY_ID}"
  if [[ -n "${GITHUB_ENV:-}" ]]; then
    {
      echo "APPLE_API_ISSUER=${API_ISSUER}"
      echo "APPLE_API_KEY=${API_KEY_ID}"
      echo "APPLE_API_KEY_PATH=${KEY_FILE}"
      echo "LUMEPEER_MACOS_NOTARIZED=1"
    } >> "${GITHUB_ENV}"
  fi
elif [[ "${KIND}" == developer-id ]]; then
  echo "::warning::Developer ID without APPLE_API_ISSUER / APPLE_API_KEY / APPLE_API_KEY_P8: the bundle is signed but not notarized, so Gatekeeper still warns on first open"
fi
