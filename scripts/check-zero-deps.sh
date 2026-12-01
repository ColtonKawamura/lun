#!/bin/sh
# Verify lun's zero-dependency claim:
#   1. Cargo.toml declares no dependencies of any kind.
#   2. Cargo.lock lists exactly one package (lun itself).
#   3. The release binary links only libraries the OS ships (macOS or Linux).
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
  # macOS: otool; Linux: ldd. Both list the shared libraries the binary needs,
  # and everything under the OS's own library directories is allowed.
  case "$(uname -s)" in
    Darwin)
      libs=$(otool -L "$bin" | tail -n +2 | awk '{print $1}')
      ;;
    Linux)
      libs=$(ldd "$bin" | awk '$2 == "=>" {print $3} $2 != "=>" && $1 ~ /^\// {print $1}')
      ;;
    *)
      echo "FAIL: unsupported platform $(uname -s) (macOS and Linux only)"
      libs=""
      fail=1
      ;;
  esac
  if [ -n "$libs" ]; then
    foreign=$(printf '%s\n' "$libs" | grep -v -E '^(/usr/lib/|/usr/lib64/|/lib/|/lib64/|/System/Library/)' || true)
    if [ -n "$foreign" ]; then
      echo "FAIL: binary links non-system libraries:"
      echo "$foreign"
      fail=1
    else
      echo "ok: binary links only system libraries:"
      printf '%s\n' "$libs" | awk '{print "    " $0}'
    fi
  fi
fi

exit $fail
