#!/usr/bin/env bash
set -euo pipefail

MSQUIC_VERSION="2.6.4"
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
THIRD_PARTY_DIR="$ROOT_DIR/third_party/msquic"
VERSION_FILE="$THIRD_PARTY_DIR/VERSION.txt"
INSTALL_DIR="$THIRD_PARTY_DIR/install"

fail() {
  echo "error: $1" >&2
  echo "action: run scripts/fetch-msquic.sh && scripts/build-msquic-macos.sh, then rerun scripts/check-msquic.sh" >&2
  exit 1
}

[[ -f "$VERSION_FILE" ]] || fail "missing $VERSION_FILE"
grep -Fq "microsoft/msquic v$MSQUIC_VERSION" "$VERSION_FILE" || fail "expected microsoft/msquic v$MSQUIC_VERSION in VERSION.txt"

[[ -d "$INSTALL_DIR/include" ]] || fail "missing msquic headers under $INSTALL_DIR/include"
[[ -d "$INSTALL_DIR/lib" ]] || fail "missing msquic libraries under $INSTALL_DIR/lib"
[[ -f "$INSTALL_DIR/include/msquic.h" ]] || fail "missing $INSTALL_DIR/include/msquic.h"
[[ -f "$INSTALL_DIR/include/msquic_posix.h" ]] || fail "missing $INSTALL_DIR/include/msquic_posix.h"

shopt -s nullglob
lib_candidates=("$INSTALL_DIR"/lib/libmsquic*.dylib)
shopt -u nullglob

LIB_PATH="${lib_candidates[0]:-}"

[[ -n "$LIB_PATH" ]] || fail "libmsquic.dylib not found under $INSTALL_DIR/lib"

if ! otool -L "$LIB_PATH" >/dev/null 2>&1; then
  fail "otool could not inspect $LIB_PATH"
fi

echo "msquic ok: microsoft/msquic v$MSQUIC_VERSION linked at $LIB_PATH"
