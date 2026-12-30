#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APP_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
WORKSPACE_DIR="$(cd "$APP_DIR/.." && pwd)"

PORT="${BEAMLINK_LISTEN_PORT:-49200}"
DURATION="${BEAMLINK_SMOKE_DURATION:-5}"
EVIDENCE_PATH="${BEAMLINK_REAL_MSQUIC_EVIDENCE:-$WORKSPACE_DIR/.sisyphus/evidence/m2-real-msquic-lan-smoke.txt}"

mkdir -p "$(dirname "$EVIDENCE_PATH")"

{
  printf 'role=mac_loopback_real_msquic\n'
  printf 'host_listen_port=%s\n' "$PORT"
  printf 'client_mode=mac_loopback_msquic\n'
  printf 'android_hardware_required=false\n'
  printf 'evidence_path=%s\n' "$EVIDENCE_PATH"
  (cd "$APP_DIR" && cargo run -q -p beamlink-host --bin BeamLinkHost -- --real-quic-smoke --listen-port "$PORT" --duration "$DURATION" --fingerprint-out)
} | tee "$EVIDENCE_PATH"
