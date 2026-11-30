#!/bin/bash
# Wrapper for `lun serve`: waits for the Tailscale interface, then exec's lun
# bound to it, so launchd never sees a fast-exit loop when Tailscale is down.
#
# Adjust LUN_BIN and LUN_BIND to your install, or set them in the launchd
# job's EnvironmentVariables. LUN_BIND defaults to "<tailscale-ip>:9120".

LUN_BIN="${LUN_BIN:-$HOME/repos/lun/target/release/lun}"
BIND="${LUN_BIND:-$(tailscale ip -4 2>/dev/null | head -n 1):9120}"
IP="${BIND%:*}"

if [ -z "$IP" ] || [ "$IP" = "$BIND" ]; then
    echo "lun serve: no Tailscale IPv4 address (is tailscale up?) — exiting"
    exit 1
fi

# Wait for the Tailscale interface
for i in $(seq 1 60); do
    if ifconfig 2>/dev/null | grep -q "inet $IP "; then
        break
    fi
    sleep 2
done

if ! ifconfig 2>/dev/null | grep -q "inet $IP "; then
    echo "lun serve: Tailscale IP $IP not found after 120s — exiting"
    exit 1
fi

if [ ! -x "$LUN_BIN" ]; then
    echo "lun serve: binary not found at $LUN_BIN"
    exit 1
fi

exec "$LUN_BIN" serve "$BIND"
