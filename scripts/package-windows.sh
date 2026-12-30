#!/usr/bin/env bash
# Builds the Windows half of a release, into target/dist. Runs on Windows, in
# the shell that comes with Git:
#
#   OpenCraft.exe                          the game, to download and open
#   OpenCraft-<version>-windows-x64.exe    the same, for the updater
#   latest-windows.json (and .sig)         what the updater looks at first
#
#   scripts/package-windows.sh <version> [< notes, a line each]
#
# With UPDATE_KEY the update is signed. See docs/releasing.md.
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION="${1:?usage: scripts/package-windows.sh <version>}"
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "a version looks like 0.1.7" >&2; exit 1; }
NOTES="$([ -t 0 ] || cat)"
OUT=target/dist
EXE="$OUT/OpenCraft-$VERSION-windows-x64.exe"

# A game that only takes signed updates needs them signed.
if [ -s crates/oc-update/update-key.pub ] && [ -z "${UPDATE_KEY:-}" ] && [ -n "${CI:-}" ]; then
  echo "there is an update-key.pub, but the UPDATE_KEY secret isn't set" >&2
  exit 1
fi

rm -rf "$OUT"
mkdir -p "$OUT"
# The C runtime goes inside, so that there's nothing else to install.
export RUSTFLAGS="-C target-feature=+crt-static"
OPENCRAFT_VERSION="$VERSION" cargo build --release --locked -p oc-client -p oc-update
cp target/release/opencraft.exe "$EXE"
cp "$EXE" "$OUT/OpenCraft.exe"

FORMAT="$("$EXE" --world-format | tr -d '\r')"
target/release/oc-release manifest "$VERSION" "$FORMAT" "$EXE" <<<"$NOTES" >"$OUT/latest-windows.json"
if [ -n "${UPDATE_KEY:-}" ]; then
  target/release/oc-release sign "$OUT/latest-windows.json"
fi
ls -lh "$OUT"
