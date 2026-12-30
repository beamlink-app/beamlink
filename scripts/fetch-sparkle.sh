#!/usr/bin/env bash
set -euo pipefail

# fetch-sparkle.sh — downloads the Sparkle update framework into third_party/.
#
# Sparkle is a large binary framework, so like msquic it is fetched at build
# time rather than committed. This mirrors scripts/fetch-msquic.sh.
#
# Usage: scripts/fetch-sparkle.sh
# Env:   SPARKLE_VERSION (default: 2.9.6)

SPARKLE_VERSION="${SPARKLE_VERSION:-2.9.6}"
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
THIRD_PARTY_DIR="$ROOT_DIR/third_party/sparkle"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

ZIP_URL="https://github.com/sparkle-project/Sparkle/releases/download/${SPARKLE_VERSION}/Sparkle-for-Swift-Package-Manager.zip"

mkdir -p "$THIRD_PARTY_DIR"

echo "fetching Sparkle ${SPARKLE_VERSION} ..."
curl -fL -o "$TMP_DIR/sparkle.zip" "$ZIP_URL"
unzip -q "$TMP_DIR/sparkle.zip" -d "$TMP_DIR"

rm -rf "$THIRD_PARTY_DIR/Sparkle.xcframework"
cp -R "$TMP_DIR/Sparkle.xcframework" "$THIRD_PARTY_DIR/"

for tool in generate_appcast sign_update generate_keys; do
  cp "$TMP_DIR/bin/$tool" "$THIRD_PARTY_DIR/" 2>/dev/null || true
  chmod +x "$THIRD_PARTY_DIR/$tool" 2>/dev/null || true
done

printf 'sparkle-project/Sparkle %s\n' "$SPARKLE_VERSION" > "$THIRD_PARTY_DIR/VERSION.txt"
echo "fetched Sparkle ${SPARKLE_VERSION} into ${THIRD_PARTY_DIR}"
