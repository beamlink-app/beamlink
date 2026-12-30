#!/bin/bash
#
# restart-terminal-runtime.sh — stop this Mac's BeamLink terminal runtime so
# the next terminal use starts the installed one (after changing runtime/herdr
# code, or to move an old launchd-managed runtime onto the BeamLink.app host).
#
# ⚠️  Ends EVERY terminal session: shells, agent CLIs, dev servers, ssh.
#     The session structure (workspaces, cwd, labels) restores on next start.
#
# Usage: scripts/restart-terminal-runtime.sh --yes
#
# The runtime is not restarted here: opening a terminal on the phone or from
# the BeamLink menu starts it again through BeamLink.app (`--terminal-host`).

set -euo pipefail

if [ "${1:-}" != "--yes" ]; then
    echo "This stops every BeamLink terminal session on this Mac." >&2
    echo "Re-run with --yes to continue." >&2
    exit 2
fi

STATE_DIR="${HOME}/Library/Application Support/BeamLink/terminal"
SOCKET="${STATE_DIR}/runtime.sock"
LABEL="com.getbeamlink.terminal"
LEGACY_PLIST="${HOME}/Library/LaunchAgents/${LABEL}.plist"

# Older versions ran the runtime as a launchd agent with KeepAlive: a plain
# shutdown would be restarted by launchd, so boot it out instead.
if launchctl print "gui/$(id -u)/${LABEL}" >/dev/null 2>&1; then
    launchctl bootout "gui/$(id -u)/${LABEL}" || true
    echo "✓ Removed the legacy launchd terminal agent"
fi
rm -f "${LEGACY_PLIST}"

python3 -I - "${SOCKET}" <<'PY'
import json
import socket
import sys
import time

path = sys.argv[1]
payload = json.dumps({"id": 1, "type": "runtime.shutdown"}).encode()
frame = b"BLT1" + bytes([1, 0x01]) + (0).to_bytes(2, "little") + len(payload).to_bytes(4, "little") + payload


def answering():
    probe = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    probe.settimeout(1)
    try:
        probe.connect(path)
        return True
    except OSError:
        return False
    finally:
        probe.close()


if not answering():
    print("✓ No terminal runtime is running")
    sys.exit(0)
link = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
link.settimeout(3)
link.connect(path)
link.sendall(frame)
try:
    link.recv(512)
except OSError:
    pass
link.close()
deadline = time.time() + 10
while time.time() < deadline:
    if not answering():
        print("✓ Terminal runtime stopped")
        sys.exit(0)
    time.sleep(0.2)
print("❗ The runtime still answers after 10s; check runtime-daemon.log in", path.rsplit("/", 1)[0], file=sys.stderr)
sys.exit(1)
PY

echo "   Next terminal open (phone or BeamLink menu) starts the installed runtime."
