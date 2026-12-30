#!/usr/bin/env bash
set -euo pipefail

MSQUIC_VERSION="2.6.4"
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
THIRD_PARTY_DIR="$ROOT_DIR/third_party/msquic"
SOURCE_DIR="$THIRD_PARTY_DIR/src"

mkdir -p "$THIRD_PARTY_DIR"

if ! command -v git >/dev/null 2>&1; then
  echo "error: git is required to fetch microsoft/msquic v$MSQUIC_VERSION" >&2
  exit 1
fi

if [[ -d "$SOURCE_DIR/.git" ]]; then
  git -C "$SOURCE_DIR" fetch --tags origin
  git -C "$SOURCE_DIR" checkout "v$MSQUIC_VERSION"
else
  git clone --branch "v$MSQUIC_VERSION" --depth 1 https://github.com/microsoft/msquic.git "$SOURCE_DIR"
fi

git -C "$SOURCE_DIR" submodule update --init --recursive --depth 1

printf 'microsoft/msquic v%s\n' "$MSQUIC_VERSION" > "$THIRD_PARTY_DIR/VERSION.txt"
echo "fetched microsoft/msquic v$MSQUIC_VERSION into $SOURCE_DIR"
