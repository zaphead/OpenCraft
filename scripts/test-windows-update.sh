#!/usr/bin/env bash
# Lets a real game update itself on Windows, twice: to a version that works,
# and to one that doesn't start and has to be undone. Then the same for a world
# that's being hosted, which the bad version damages first. For a throwaway checkout,
# such as in CI: it puts a key of its own in the place of the real one.
set -euo pipefail
cd "$(dirname "$0")/.."
[ -n "${CI:-}" ] || { echo "this replaces update-key.pub; run it with CI=1 in a throwaway checkout" >&2; exit 1; }

WORK="$PWD/target/update-test"
SITE="$WORK/site"
rm -rf "$WORK"
mkdir -p "$SITE/latest/download" "$WORK/here"
export OPENCRAFT_UPDATE_URL=http://127.0.0.1:8765
cargo build --locked -p oc-update
target/debug/oc-release new-key "$WORK/key" crates/oc-update/update-key.pub
UPDATE_KEY="$(cat "$WORK/key")"
export UPDATE_KEY

for v in 0.1.1 0.1.2; do
  OPENCRAFT_VERSION=$v cargo build --locked -p oc-client -p oc-update
  cp target/debug/opencraft.exe "$WORK/$v.exe"
done
cat >"$WORK/broken.rs" <<'RS'
fn main() {
    if std::env::args().any(|a| a == "--version") {
        println!("opencraft 0.1.3");
    } else {
        let args: Vec<String> = std::env::args().collect();
        if args.iter().any(|a| a == "--serve") {
            let data = &args[args.iter().position(|a| a == "--data-dir").unwrap() + 1];
            std::fs::write(std::path::Path::new(data).join("worlds/Home/level.json"), "{}").unwrap();
        }
        std::process::exit(1);
    }
}
RS
rustc -o "$WORK/0.1.3.exe" "$WORK/broken.rs"

offer() {
  local file="OpenCraft-$1-windows-x64.exe"
  mkdir -p "$SITE/download/v$1"
  cp "$WORK/$1.exe" "$SITE/download/v$1/$file"
  target/debug/oc-release manifest "$1" 3 "$SITE/download/v$1/$file" <<<"Things" >"$SITE/latest/download/latest-windows.json"
  target/debug/oc-release sign "$SITE/latest/download/latest-windows.json"
}

GAME="$WORK/here/OpenCraft.exe"
DATA="$WORK/data"
is() { "$GAME" --version | tr -d '\r' | awk '{print $NF}'; }
stop() { taskkill //F //IM OpenCraft.exe >/dev/null 2>&1 || true; }
# Waits for something to become true.
await() {
  local what="$1"; shift
  for _ in $(seq 120); do
    if "$@"; then return; fi
    sleep 1
  done
  echo "timed out waiting for $what" >&2
  ls -la "$WORK/here" "$DATA" "$DATA/updates" >&2 || true
  cat "$WORK"/*.log >&2 || true
  exit 1
}

(cd "$SITE" && exec python -m http.server 8765 --bind 127.0.0.1) >"$WORK/site.log" 2>&1 &
trap 'kill $! 2>/dev/null || true; stop' EXIT
await "the site" curl -fs -o /dev/null http://127.0.0.1:8765/

updated() { [ "$(is)" = 0.1.2 ] && [ ! -e "$WORK/here/OpenCraft-previous.exe" ]; }
offer 0.1.2
cp "$WORK/0.1.1.exe" "$GAME"
"$GAME" --update-now --data-dir "$(cygpath -w "$DATA")" >"$WORK/first.log" 2>&1 &
await "the update" updated
stop
echo "updated itself to 0.1.2, and tidied up"

undone() { [ -e "$DATA/updates/failed" ] && [ "$(is)" = 0.1.2 ] && [ ! -e "$WORK/here/OpenCraft-previous.exe" ]; }
offer 0.1.3
"$GAME" --update-now --data-dir "$(cygpath -w "$DATA")" >"$WORK/second.log" 2>&1 &
await "a broken update to be undone" undone
stop
[ "$(tr -d '\r\n' <"$DATA/updates/failed")" = 0.1.3 ]
echo "went back to 0.1.2 when 0.1.3 didn't start"
[ "$(ls "$WORK/here")" = OpenCraft.exe ] || { ls "$WORK/here"; exit 1; }

# The same with a world that others may be in.
open() { (exec 3<>/dev/tcp/127.0.0.1/4747) 2>/dev/null; }
serves() { "$1" && open && [ ! -e "$DATA/worlds/Home/server/updating.json" ]; }
serve() { "$GAME" --serve Home --seed 77 --update-now --data-dir "$(cygpath -w "$DATA")" >"$WORK/$1.log" 2>&1 & }
rm -rf "$DATA"
offer 0.1.2
cp "$WORK/0.1.1.exe" "$GAME"
serve third
await "the server's update" serves updated
stop
[ "$(ls "$DATA/worlds/Home/backups" | wc -l)" = 1 ]
echo "a server updated itself to 0.1.2, and serves again"

offer 0.1.3
serve fourth
await "the server's broken update to be undone" serves undone
stop
grep -q '"seed": *77' "$DATA/worlds/Home/level.json"
echo "a server went back to 0.1.2, with its world as it was"
