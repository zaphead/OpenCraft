#!/usr/bin/env bash
# In the release action: puts the signing certificate where codesign finds it,
# and tells the steps after this one about it. Without one, builds stay
# unsigned; with only some of what's needed, stop.
set -euo pipefail

if [ -z "${CERTIFICATE:-}${CERTIFICATE_PASSWORD:-}${API_KEY:-}" ]; then
  echo "::notice::No signing secrets yet, so this is an unsigned test build."
  exit 0
fi
: "${CERTIFICATE:?the MACOS_CERTIFICATE secret is missing}"
: "${CERTIFICATE_PASSWORD:?the MACOS_CERTIFICATE_PASSWORD secret is missing}"
: "${API_KEY:?the NOTARY_KEY secret is missing}"

chain="$RUNNER_TEMP/signing.keychain-db"
pass="$(uuidgen)"
umask 077
base64 --decode <<<"$CERTIFICATE" >"$RUNNER_TEMP/certificate.p12"
printf '%s\n' "$API_KEY" >"$RUNNER_TEMP/notary.p8"
security create-keychain -p "$pass" "$chain"
security set-keychain-settings -lut 7200 "$chain"
security unlock-keychain -p "$pass" "$chain"
security import "$RUNNER_TEMP/certificate.p12" -P "$CERTIFICATE_PASSWORD" -k "$chain" -T /usr/bin/codesign >/dev/null
rm "$RUNNER_TEMP/certificate.p12"
security set-key-partition-list -S apple-tool:,apple: -s -k "$pass" "$chain" >/dev/null
security list-keychains -d user -s "$chain" login.keychain-db

identity="$(security find-identity -v -p codesigning "$chain" | awk '/Developer ID Application/ { print $2; exit }')"
[ -n "$identity" ] || { echo "MACOS_CERTIFICATE holds no Developer ID Application certificate" >&2; exit 1; }
{
  echo "SIGN_IDENTITY=$identity"
  echo "NOTARY_KEY=$RUNNER_TEMP/notary.p8"
} >>"$GITHUB_ENV"
