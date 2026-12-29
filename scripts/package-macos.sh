#!/usr/bin/env bash
# Builds what a release is made of, into target/dist:
#
#   OpenCraft.dmg                          to install from
#   OpenCraft-<version>-macos-arm64.zip    what the updater fetches
#   latest.json (and .sig)                 what the updater looks at first
#
#   scripts/package-macos.sh <version> [< notes, a line each]
#
# With SIGN_IDENTITY it's signed with that certificate, and with NOTARY_KEY
# (a .p8 file), NOTARY_KEY_ID and NOTARY_ISSUER checked by Apple. Without,
# it's a test build that macOS asks about. With UPDATE_KEY the update is
# signed too. See docs/releasing.md.
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION="${1:?usage: scripts/package-macos.sh <version>}"
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "a version looks like 0.1.7" >&2; exit 1; }
NOTES="$([ -t 0 ] || cat)"
OUT=target/dist
APP="$OUT/app/OpenCraft.app"
ZIP="$OUT/OpenCraft-$VERSION-macos-arm64.zip"
DMG="$OUT/OpenCraft.dmg"

# A game that only takes signed updates needs them signed.
if [ -s crates/oc-update/update-key.pub ] && [ -z "${UPDATE_KEY:-}" ] && [ -n "${CI:-}" ]; then
  echo "there is an update-key.pub, but the UPDATE_KEY secret isn't set" >&2
  exit 1
fi

rm -rf "$OUT"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
export MACOSX_DEPLOYMENT_TARGET=13.0
OPENCRAFT_VERSION="$VERSION" cargo build --release --locked -p oc-client -p oc-update
cp target/release/opencraft "$APP/Contents/MacOS/OpenCraft"
strip -S "$APP/Contents/MacOS/OpenCraft"

cp packaging/Info.plist "$APP/Contents/Info.plist"
plutil -replace CFBundleShortVersionString -string "$VERSION" "$APP/Contents/Info.plist"
plutil -replace CFBundleVersion -string "$VERSION" "$APP/Contents/Info.plist"

ICONS="$OUT/OpenCraft.iconset"
mkdir "$ICONS"
for s in 16 32 128 256 512; do
  sips -z $s $s packaging/icon.png --out "$ICONS/icon_${s}x$s.png" >/dev/null
  sips -z $((s * 2)) $((s * 2)) packaging/icon.png --out "$ICONS/icon_${s}x$s@2x.png" >/dev/null
done
iconutil -c icns "$ICONS" -o "$APP/Contents/Resources/OpenCraft.icns"
rm -r "$ICONS"

notarize() {
  local log="$OUT/notary.json"
  xcrun notarytool submit "$1" --key "$NOTARY_KEY" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER" \
    --wait --timeout 75m --output-format json >"$log" || true
  local status id
  status="$(plutil -extract status raw "$log" 2>/dev/null)" || status=""
  if [ "$status" != Accepted ]; then
    cat "$log" >&2
    if [ "$status" != Invalid ] && [ "$status" != Rejected ]; then
      echo "no answer from Apple about $1 yet; run this again later" >&2
      exit 1
    fi
    id="$(plutil -extract id raw "$log" 2>/dev/null)" &&
      xcrun notarytool log "$id" --key "$NOTARY_KEY" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER" >&2
    echo "Apple didn't accept $1" >&2
    exit 1
  fi
  rm "$log"
}

if [ -n "${SIGN_IDENTITY:-}" ]; then
  codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" "$APP"
else
  echo "no certificate: this is an unsigned test build"
  codesign --force --sign - "$APP"
fi
codesign --verify --deep --strict "$APP"

ditto -c -k --keepParent "$APP" "$ZIP"
if [ -n "${NOTARY_KEY:-}" ]; then
  notarize "$ZIP"
  xcrun stapler staple "$APP"
  # Again, now with Apple's ticket inside.
  rm "$ZIP"
  ditto -c -k --keepParent "$APP" "$ZIP"
fi

ln -s /Applications "$OUT/app/Applications"
hdiutil create -volname OpenCraft -srcfolder "$OUT/app" -format UDZO -quiet "$DMG"
if [ -n "${SIGN_IDENTITY:-}" ]; then
  codesign --timestamp --sign "$SIGN_IDENTITY" "$DMG"
fi
if [ -n "${NOTARY_KEY:-}" ]; then
  notarize "$DMG"
  xcrun stapler staple "$DMG"
fi

FORMAT="$(target/release/opencraft --world-format)"
target/release/oc-release manifest "$VERSION" "$FORMAT" "$ZIP" <<<"$NOTES" >"$OUT/latest.json"
if [ -n "${UPDATE_KEY:-}" ]; then
  target/release/oc-release sign "$OUT/latest.json"
fi
ls -lh "$OUT"
