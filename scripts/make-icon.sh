#!/bin/bash
#
# make-icon.sh
#
# Regenerates resources/AppIcon.icns from the brand PNG (the 512x512 navy
# device glyph shared with the Android app). The white background is the
# shipped Android look and is kept intentionally.
#
# The .icns is committed to the repo; re-run this only when the brand icon
# changes. scripts/assemble-app.sh calls this automatically if the .icns
# is missing.
#
# Usage: scripts/make-icon.sh [source-png]
#   source-png defaults to ../AndroidApp/app/src/main/ic_launcher-playstore.png
#

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"

SRC_PNG="${1:-${PROJECT_DIR}/../AndroidApp/app/src/main/ic_launcher-playstore.png}"
ICONSET_DIR="${PROJECT_DIR}/resources/AppIcon.iconset"
OUT_ICNS="${PROJECT_DIR}/resources/AppIcon.icns"

if [ ! -f "$SRC_PNG" ]; then
    echo "❌ Source icon not found: $SRC_PNG" >&2
    exit 1
fi

echo "🎨 Building AppIcon.icns from ${SRC_PNG}..."

rm -rf "$ICONSET_DIR"
mkdir -p "$ICONSET_DIR"

# The brand PNG is full-bleed (Android masks it at runtime). macOS needs the
# shape baked in: 824px rounded body on a 1024 canvas with margin + shadow,
# or the app looks oversized next to every other Dock icon.
PADDED_PNG="${ICONSET_DIR}/padded-1024.png"
swift "${SCRIPT_DIR}/pad-icon.swift" "$SRC_PNG" "$PADDED_PNG"
SRC_PNG="$PADDED_PNG"
# Unbundled dev builds (make dev) have no .icns; they read this copy.
cp "$PADDED_PNG" "${PROJECT_DIR}/crates/beamlink-app/resources/bundle/AppIcon-dock.png"

# Standard iconset layout: 16/32/128/256/512 plus @2x variants.
sips -z 16 16     "$SRC_PNG" --out "${ICONSET_DIR}/icon_16x16.png"      >/dev/null
sips -z 32 32     "$SRC_PNG" --out "${ICONSET_DIR}/icon_16x16@2x.png"   >/dev/null
sips -z 32 32     "$SRC_PNG" --out "${ICONSET_DIR}/icon_32x32.png"      >/dev/null
sips -z 64 64     "$SRC_PNG" --out "${ICONSET_DIR}/icon_32x32@2x.png"   >/dev/null
sips -z 128 128   "$SRC_PNG" --out "${ICONSET_DIR}/icon_128x128.png"    >/dev/null
sips -z 256 256   "$SRC_PNG" --out "${ICONSET_DIR}/icon_128x128@2x.png" >/dev/null
sips -z 256 256   "$SRC_PNG" --out "${ICONSET_DIR}/icon_256x256.png"    >/dev/null
sips -z 512 512   "$SRC_PNG" --out "${ICONSET_DIR}/icon_256x256@2x.png" >/dev/null
sips -z 512 512   "$SRC_PNG" --out "${ICONSET_DIR}/icon_512x512.png"    >/dev/null
sips -z 1024 1024 "$SRC_PNG" --out "${ICONSET_DIR}/icon_512x512@2x.png" >/dev/null
rm -f "$PADDED_PNG"

iconutil -c icns "$ICONSET_DIR" -o "$OUT_ICNS"
rm -rf "$ICONSET_DIR"

echo "✅ ${OUT_ICNS}"
