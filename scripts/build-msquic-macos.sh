#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
THIRD_PARTY_DIR="$ROOT_DIR/third_party/msquic"
SOURCE_DIR="$THIRD_PARTY_DIR/src"
BUILD_DIR="$THIRD_PARTY_DIR/build"
INSTALL_DIR="$THIRD_PARTY_DIR/install"

if [[ ! -d "$SOURCE_DIR" ]]; then
  echo "error: msquic source missing. Run scripts/fetch-msquic.sh first." >&2
  exit 1
fi

if ! command -v cmake >/dev/null 2>&1; then
  echo "error: cmake is required to build msquic for macOS. Install it, then rerun this script." >&2
  exit 1
fi

if ! command -v ninja >/dev/null 2>&1; then
  echo "error: ninja is required to build msquic for macOS. Install it, then rerun this script." >&2
  exit 1
fi

OPENSSL_ROOT_DIR="$(brew --prefix openssl@3)"

# Clear stale CMake cache so deprecated TLS options do not leak across reruns.
rm -rf "$BUILD_DIR"

cmake -S "$SOURCE_DIR" -B "$BUILD_DIR" -G Ninja \
  -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_INSTALL_PREFIX="$INSTALL_DIR" \
  -DQUIC_BUILD_TEST=OFF \
  -DQUIC_BUILD_TOOLS=OFF \
  -DQUIC_TLS_LIB=quictls \
  -DQUIC_USE_SYSTEM_LIBCRYPTO=ON \
  -DOPENSSL_ROOT_DIR="$OPENSSL_ROOT_DIR"

cmake --build "$BUILD_DIR"
cmake --install "$BUILD_DIR"

echo "built msquic for macOS into $INSTALL_DIR"
