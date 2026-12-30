#!/usr/bin/env bash
# Fetch the pinned Ghostty source for the terminal runtime and apply
# BeamLink's libghostty-vt patches (terminal/runtime/patches/libghostty-vt,
# carried over from herdr v0.9.5) into third_party/libghostty-vt
# (git-ignored).
#
# Idempotent: a stamp file records the pin and the patch set, and a matching
# stamp means there is nothing to do. A changed pin or patch set re-checks out
# the pinned commit in place (the patches only modify tracked files) and
# applies the patches again. Nothing is deleted.
#
# Usage: scripts/fetch-libghostty-vt.sh
#   LIBGHOSTTY_VT_DIR  destination (default third_party/libghostty-vt)
#   GHOSTTY_REPO       git remote (default https://github.com/ghostty-org/ghostty.git)
set -euo pipefail

ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
PIN=44f2a44df7e8c4a0c6df3f7d872ef3d7ead88e51
VERSION_STRING="1.3.2-HEAD-+${PIN:0:9}"
REPO=${GHOSTTY_REPO:-https://github.com/ghostty-org/ghostty.git}
DEST=${LIBGHOSTTY_VT_DIR:-"$ROOT/third_party/libghostty-vt"}
PATCH_DIR="$ROOT/terminal/runtime/patches/libghostty-vt"
STAMP="$DEST/.beamlink-stamp"

shopt -s nullglob
patches=("$PATCH_DIR"/*.patch)
shopt -u nullglob
if (( ${#patches[@]} == 0 )); then
  echo "error: no patches in $PATCH_DIR" >&2
  exit 1
fi

patch_sum=$(cat "${patches[@]}" | shasum -a 256 | cut -d' ' -f1)
want="$PIN $patch_sum"

if [[ -f "$STAMP" && "$(cat "$STAMP")" == "$want" ]]; then
  echo "libghostty-vt already at ${PIN:0:9} with the current patches ($DEST)"
  exit 0
fi

if [[ -e "$DEST" && ! -d "$DEST/.git" ]]; then
  echo "error: $DEST exists but is not a checkout made by this script; move it away first" >&2
  exit 1
fi

mkdir -p "$(dirname "$DEST")"
if [[ ! -d "$DEST/.git" ]]; then
  git init -q "$DEST"
  git -C "$DEST" remote add origin "$REPO"
fi

echo "fetching Ghostty ${PIN:0:9} into $DEST"
git -C "$DEST" fetch -q --depth 1 origin "$PIN"
# -f drops the previously applied patches; they touch tracked files only.
git -C "$DEST" checkout -q -f --detach FETCH_HEAD

head=$(git -C "$DEST" rev-parse HEAD)
if [[ "$head" != "$PIN" ]]; then
  echo "error: fetched $head, expected $PIN" >&2
  exit 1
fi

# The patches are recorded against herdr's vendor/libghostty-vt/ tree.
for p in "${patches[@]}"; do
  git -C "$DEST" apply -p3 "$p"
  echo "applied $(basename "$p")"
done

# `zig build dist` writes VERSION into the source dist; the runtime's
# ghostty-vt build script reads it for -Dversion-string.
printf '%s\n' "$VERSION_STRING" > "$DEST/VERSION"
printf '%s\n' "$want" > "$STAMP"
echo "libghostty-vt ready: $VERSION_STRING"
