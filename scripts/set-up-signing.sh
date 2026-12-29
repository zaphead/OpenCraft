#!/usr/bin/env bash
# Gives GitHub what it needs to sign releases. Run it once, yourself: it asks
# for each thing and sends it straight to the repository's secrets. Nothing
# is printed or kept in the repository but the public half of the update key.
#
#   scripts/set-up-signing.sh <certificate.p12> <AuthKey_XXXX.p8> [issuer id]
set -euo pipefail
cd "$(dirname "$0")/.."

P12="${1:?usage: scripts/set-up-signing.sh <certificate.p12> <AuthKey_XXXX.p8> [issuer id]}"
P8="${2:?usage: scripts/set-up-signing.sh <certificate.p12> <AuthKey_XXXX.p8> [issuer id]}"
REPO=zaphead/OpenCraft
KEEP="$HOME/.config/opencraft/update-key"
[ -f "$P12" ] || { echo "there's no $P12" >&2; exit 1; }
grep -q "BEGIN PRIVATE KEY" "$P8" || { echo "$P8 isn't an App Store Connect key" >&2; exit 1; }
gh auth status >/dev/null

read -rsp "Password of the .p12: " PASSWORD; echo
# Opens with that password, and holds the right certificate and its key.
CERTS="$(printf '%s\n' "$PASSWORD" | /usr/bin/openssl pkcs12 -in "$P12" -nokeys -passin stdin 2>/dev/null)" ||
  { echo "that password doesn't open $P12" >&2; exit 1; }
grep -q "Developer ID Application" <<<"$CERTS" || { echo "$P12 holds no Developer ID Application certificate" >&2; exit 1; }
printf '%s\n' "$PASSWORD" | /usr/bin/openssl pkcs12 -in "$P12" -nocerts -nodes -passin stdin 2>/dev/null | grep -q "PRIVATE KEY" ||
  { echo "$P12 holds the certificate without its private key" >&2; exit 1; }
# Apple names the file after the key.
KEY_ID="$(basename "$P8" .p8)"
KEY_ID="${KEY_ID#AuthKey_}"
ISSUER="${3:-}"
[ -n "$ISSUER" ] || read -rp "Issuer ID (above the list of keys): " ISSUER
[ -n "$PASSWORD" ] && [ -n "$KEY_ID" ] && [ -n "$ISSUER" ] || { echo "all three are needed" >&2; exit 1; }

echo "Asking Apple whether the key works..."
xcrun notarytool history --key "$P8" --key-id "$KEY_ID" --issuer "$ISSUER" >/dev/null

# Our own key, so that the game takes updates from nobody else.
(umask 077; mkdir -p "$(dirname "$KEEP")")
cargo run -q --release -p oc-update --bin oc-release -- new-key "$KEEP" crates/oc-update/update-key.pub

base64 -i "$P12" | gh secret set MACOS_CERTIFICATE -R "$REPO"
printf %s "$PASSWORD" | gh secret set MACOS_CERTIFICATE_PASSWORD -R "$REPO"
gh secret set NOTARY_KEY -R "$REPO" <"$P8"
printf %s "$KEY_ID" | gh secret set NOTARY_KEY_ID -R "$REPO"
printf %s "$ISSUER" | gh secret set NOTARY_ISSUER -R "$REPO"
gh secret set UPDATE_KEY -R "$REPO" <"$KEEP"

cat <<DONE

Done. Two things are left:
  1. Commit crates/oc-update/update-key.pub and push it to main. Releases are signed from then on.
  2. Back up $KEEP somewhere safe. Without it, games
     that are already installed can't be sent another update.
DONE
