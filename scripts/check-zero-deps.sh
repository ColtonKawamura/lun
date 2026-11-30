#!/bin/sh
# Verify lun's zero-dependency claim:
#   1. Cargo.toml declares no dependencies of any kind.
#   2. Cargo.lock lists exactly one package (lun itself).
#   3. The release binary links only libraries that ship with macOS.
# Usage: scripts/check-zero-deps.sh [--no-build]
set -eu
cd "$(dirname "$0")/.."
fail=0

if awk '
  /^\[(dependencies|dev-dependencies|build-dependencies)/ { in_deps = 1; next }
  /^\[/ { in_deps = 0 }
  in_deps && NF && $0 !~ /^[[:space:]]*#/ { found = 1 }
  END { exit !found }' Cargo.toml; then
  echo "FAIL: Cargo.toml declares dependencies"
  fail=1
else
  echo "ok: Cargo.toml has no dependencies"
fi

packages=$(grep -c '^name = ' Cargo.lock)
if [ "$packages" -ne 1 ]; then
  echo "FAIL: Cargo.lock lists $packages packages (expected only lun)"
  fail=1
else
  echo "ok: Cargo.lock lists only lun"
fi

if [ "${1:-}" != "--no-build" ]; then
  cargo build --release --offline
fi
bin=target/release/lun
if [ -x "$bin" ]; then
  foreign=$(otool -L "$bin" | tail -n +2 | awk '{print $1}' | grep -v -E '^(/usr/lib/|/System/Library/)' || true)
  if [ -n "$foreign" ]; then
    echo "FAIL: binary links non-system libraries:"
    echo "$foreign"
    fail=1
  else
    echo "ok: binary links only system libraries:"
    otool -L "$bin" | tail -n +2 | awk '{print "    " $1}'
  fi
fi

exit $fail
