#!/bin/bash
#
# check-virtual-display.sh — verifies CGVirtualDisplay still works on this macOS.
#
# Privacy mode (WON-180) is built on the private CoreGraphics API CGVirtualDisplay.
# Apple can rename the class, its selectors or its property keys in any release,
# and the failure is silent: displays simply never appear. Run this after every
# macOS update, and whenever privacy mode stops hiding the screen.
#
# Must run in a logged-in GUI session — WindowServer will not create displays for
# a process with no window server connection (ssh, CI).
#
# Usage: scripts/check-virtual-display.sh [count]
#   count defaults to 3, which also exercises the per-display EDID identifiers
#   that a single display would not.
#

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
COUNT="${1:-3}"

HELPER=""
for candidate in \
    "${PROJECT_DIR}/build/BeamLink.app/Contents/MacOS/VirtualDisplayHelper" \
    "${PROJECT_DIR}/target/release/VirtualDisplayHelper" \
    "${PROJECT_DIR}/target/debug/VirtualDisplayHelper"; do
    if [ -x "$candidate" ]; then
        HELPER="$candidate"
        break
    fi
done

if [ -z "$HELPER" ]; then
    echo "🔨 No helper binary found — building..."
    (cd "$PROJECT_DIR" && bash scripts/fetch-gpui.sh && cargo build -q -p beamlink-virtual-display --bin VirtualDisplayHelper)
    HELPER="${PROJECT_DIR}/target/debug/VirtualDisplayHelper"
fi

echo "🔍 Helper: ${HELPER}"
echo "🔍 macOS:  $(sw_vers -productVersion) ($(uname -m))"
echo "🔍 Creating ${COUNT} virtual display(s)..."

STATE_FILE="$(mktemp -t beamlink_vd_check)"
LOG_FILE="$(mktemp -t beamlink_vd_check_log)"
cleanup() {
    [ -n "${HELPER_PID:-}" ] && kill "$HELPER_PID" 2>/dev/null || true
    rm -f "$STATE_FILE" "$LOG_FILE"
}
trap cleanup EXIT

"$HELPER" --count "$COUNT" --state-file "$STATE_FILE" >"$LOG_FILE" 2>&1 &
HELPER_PID=$!

# Creation is serialised with a short pause per display; allow generous margin.
DEADLINE=$((SECONDS + 10 + 3 * COUNT))
CREATED=0
while [ $SECONDS -lt $DEADLINE ]; do
    if ! kill -0 "$HELPER_PID" 2>/dev/null; then
        break
    fi
    CREATED="$(grep -c '[0-9]' "$STATE_FILE" 2>/dev/null || echo 0)"
    [ "$CREATED" -ge "$COUNT" ] && break
    sleep 0.5
done

echo
echo "--- helper output ---"
cat "$LOG_FILE"
echo "---------------------"
echo

if [ "$CREATED" -ge "$COUNT" ]; then
    echo "✅ PASS — ${CREATED}/${COUNT} virtual display(s) created"
    echo "   IDs: $(tr '\n' ' ' <"$STATE_FILE")"
    exit 0
fi

echo "❌ FAIL — only ${CREATED}/${COUNT} created"
echo
echo "If the count is 1 and more were requested, the per-display EDID identifiers"
echo "(vendorID/productID/serialNum) are colliding — WindowServer rejects a second"
echo "display that reports the same triple. See crates/beamlink-virtual-display."
echo
echo "If the count is 0, CGVirtualDisplay itself is likely unavailable or its"
echo "interface changed in this macOS release. Privacy mode cannot work until"
echo "that is resolved; see WON-184."
exit 1
