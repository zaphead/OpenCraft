#!/usr/bin/env bash
# Runs all the tests. Do it before pushing to main: a release runs none.
#
# Those in `tests::` and `game::tests::` play in real time, and can go wrong
# when the machine stalls. One of them that fails is tried again by itself, up
# to twice, and says so. Whatever is really broken fails each time. Any other
# test only gets one go.
set -uo pipefail
cd "$(dirname "$0")/.."

LOG="$(mktemp)"
FAILED=""

try() {
  cargo test --locked "$@" 2>&1 | tee "$LOG" && return
  local names
  names="$(sed -E $'s/\x1b\\[[0-9;]*m//g' "$LOG" | tr -d '\r' | sed -nE 's/^test ([^ ]+) .*FAILED$/\1/p')"
  # It didn't compile, or fell over.
  if [ -z "$names" ] || grep -q "process didn't exit successfully" "$LOG"; then
    exit 1
  fi
  FAILED="$FAILED $names"
}

# Whatever fails, the rest is still tried, to know of all of it at once.
try --workspace --no-fail-fast --exclude oc-client
try -p oc-client -- --skip game::tests::
# These take the whole machine, so they come one at a time.
try -p oc-client -- game::tests:: --test-threads=1

bad=0
for name in $FAILED; do
  case "$name" in
    tests::* | game::tests::*) ;;
    *)
      echo "$name failed"
      bad=1
      continue
      ;;
  esac
  passed=
  for _ in 1 2; do
    if cargo test --locked --workspace -- --exact "$name" 2>&1 | tee "$LOG" && tr -d '\r' <"$LOG" | grep -q "^test $name .*ok$"; then
      passed=1
      break
    fi
  done
  if [ -n "$passed" ]; then
    echo "::warning::$name failed at first, and passed when tried again by itself"
  else
    echo "$name failed three times"
    bad=1
  fi
done
exit $bad
