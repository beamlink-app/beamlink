#!/usr/bin/env bash
# msquic v2.6.4 헤더의 구조체 크기·오프셋·상수 골든을 다시 만든다.
#
# layout.c 를 clang 으로 pinned 헤더(third_party/msquic/install/include)에
# 대고 컴파일·실행해 crates/beamlink-quic/tests/golden/msquic_layout.txt 를
# 쓴다. msquic pin 을 바꿀 때만 다시 돌린다 — Rust 테스트는 이 파일을
# 계약으로 취급한다(ffi.rs 의 #[repr(C)] 선언과 비교).
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
include="$root/third_party/msquic/install/include"
out="$root/crates/beamlink-quic/tests/golden/msquic_layout.txt"
build="$(mktemp -d "${TMPDIR:-/tmp}/beamlink-msquic-layout.XXXXXX")"
trap 'rm -rf "$build"' EXIT

if [[ ! -f "$include/msquic.h" ]]; then
    echo "msquic headers not found at $include (scripts/fetch-msquic.sh)" >&2
    exit 1
fi

clang -std=c11 -Wall -Werror -I "$include" \
    "$root/tools/parity/msquic-layout/layout.c" -o "$build/layout"

mkdir -p "$(dirname "$out")"
{
    echo "# msquic v2.6.4 layout golden — tools/parity/msquic-layout/generate.sh"
    "$build/layout"
} > "$out.tmp"
mv "$out.tmp" "$out"
echo "wrote $(grep -vc '^#' "$out") records to ${out#"$root"/}"
