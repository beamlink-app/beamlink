#!/bin/bash
#
# build-terminal-runtime.sh — build the bundled BeamLink terminal runtime
#
# Compiles the BeamLink-owned engine workspace (terminal/runtime) into
#   terminal/runtime/target/release/beamlink-terminal-runtime   (runtime daemon)
#
# The Ghostty source for the libghostty-vt binding is fetched (git-ignored)
# into third_party/libghostty-vt by scripts/fetch-libghostty-vt.sh; this
# script runs it first so a fresh checkout builds with one command.
#
# Requirements:
#   - Rust (cargo) 1.96+
#   - Zig 0.16.x (libghostty-vt is built with zig). Resolution order:
#     $ZIG, brew zig, zig on PATH with a 0.16 version.
#   - macOS SDK / Xcode command line tools
#
# Env:
#   ZIG               explicit zig binary path
#   CARGO_TARGET_DIR  override cargo target dir
#

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
RUNTIME_DIR="${PROJECT_DIR}/terminal/runtime"

find_zig() {
    if [ -n "${ZIG:-}" ] && command -v "$ZIG" >/dev/null 2>&1; then
        echo "$ZIG"; return 0
    fi
    if command -v brew >/dev/null 2>&1; then
        local brew_zig
        brew_zig="$(brew --prefix zig 2>/dev/null)/bin/zig" || true
        if [ -x "$brew_zig" ]; then echo "$brew_zig"; return 0; fi
    fi
    if command -v zig >/dev/null 2>&1; then
        if zig version 2>/dev/null | grep -q '^0\.16\.'; then
            echo zig; return 0
        fi
    fi
    return 1
}

if ! ZIG_BIN="$(find_zig)"; then
    echo "❗ Zig 0.16.x is required to build libghostty-vt." >&2
    echo "   Install:  brew install zig" >&2
    echo "   Or set:   ZIG=/path/to/zig scripts/build-terminal-runtime.sh" >&2
    exit 1
fi
echo "  using zig: $($ZIG_BIN version) ($ZIG_BIN)"

if ! command -v cargo >/dev/null 2>&1; then
    echo "❗ cargo (Rust) is required." >&2
    exit 1
fi

echo "🔨 Fetching libghostty-vt (pinned Ghostty + local patches)..."
export ZIG="$ZIG_BIN"
bash "${SCRIPT_DIR}/fetch-libghostty-vt.sh"

echo "🔨 Building beamlink-terminal-runtime (release)..."
cd "$RUNTIME_DIR"
cargo build --release --bin beamlink-terminal-runtime

TARGET_DIR="${CARGO_TARGET_DIR:-$RUNTIME_DIR/target}"
BIN="${TARGET_DIR}/release/beamlink-terminal-runtime"
if [ ! -x "$BIN" ]; then
    echo "❗ Expected binary not found at $BIN" >&2
    exit 1
fi
echo "✅ Built $BIN"
