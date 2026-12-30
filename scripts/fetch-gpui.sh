#!/usr/bin/env bash
# crates.io 의 gpui 0.2.2 를 받아 체크섬을 확인하고 git 제외 폴더 third_party/gpui 에 푼 뒤
# patches/gpui/*.patch 를 적용한다. 루트 Cargo.toml 의 [patch.crates-io] 가 이 폴더를 쓴다.
#
# 멱등: 버전·체크섬·패치 묶음을 적은 stamp 가 같으면 아무것도 하지 않는다. 패치 묶음이 바뀌면 이 스크립트가
# 만든 폴더(stamp 있음)만 지우고 다시 푼다. stamp 없는 폴더가 있으면 손대지 않고 멈춘다.
#
# 사용: scripts/fetch-gpui.sh
#   GPUI_DIR       풀 곳(기본 third_party/gpui)
#   GPUI_CRATE_URL 받을 주소(기본 https://static.crates.io/crates/gpui/gpui-0.2.2.crate)
set -euo pipefail

ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
VERSION=0.2.2
SHA256=979b45cfa6ec723b6f42330915a1b3769b930d02b2d505f9697f8ca602bee707
URL=${GPUI_CRATE_URL:-"https://static.crates.io/crates/gpui/gpui-${VERSION}.crate"}
DEST=${GPUI_DIR:-"$ROOT/third_party/gpui"}
PATCH_DIR="$ROOT/patches/gpui"
STAMP="$DEST/.beamlink-stamp"

shopt -s nullglob
patches=("$PATCH_DIR"/*.patch)
shopt -u nullglob
if (( ${#patches[@]} == 0 )); then
  echo "error: no patches in $PATCH_DIR" >&2
  exit 1
fi
patch_sum=$(cat "${patches[@]}" | shasum -a 256 | cut -d' ' -f1)
want="$VERSION $SHA256 $patch_sum"

if [[ -f "$STAMP" && "$(cat "$STAMP")" == "$want" ]]; then
  echo "gpui already at $VERSION with the current patches ($DEST)"
  exit 0
fi
if [[ -e "$DEST" && ! -f "$STAMP" ]]; then
  echo "error: $DEST exists but was not made by this script; move it away first" >&2
  exit 1
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
echo "fetching gpui $VERSION"
curl -fsSL "$URL" -o "$work/gpui.crate"
got=$(shasum -a 256 "$work/gpui.crate" | cut -d' ' -f1)
if [[ "$got" != "$SHA256" ]]; then
  echo "error: checksum $got, expected $SHA256" >&2
  exit 1
fi
mkdir -p "$work/src"
tar -xzf "$work/gpui.crate" -C "$work/src" --strip-components 1
for p in "${patches[@]}"; do
  patch -s -p1 -d "$work/src" < "$p"
  echo "applied $(basename "$p")"
done
printf '%s\n' "$want" > "$work/src/.beamlink-stamp"

# 이 스크립트가 만든 옛 폴더(stamp 있음)만 바꾼다.
if [[ -e "$DEST" ]]; then
  rm -rf "$DEST"
fi
mkdir -p "$(dirname "$DEST")"
mv "$work/src" "$DEST"
echo "gpui ready: $VERSION + ${#patches[@]} patch(es) ($DEST)"
