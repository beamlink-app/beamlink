#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APP_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
WORKSPACE_DIR="$(cd "$APP_DIR/.." && pwd)"

PORT="${BEAMLINK_LISTEN_PORT:-49200}"
DURATION="${BEAMLINK_SMOKE_DURATION:-3}"
LOG_PATH="${BEAMLINK_SMOKE_LOG:-$WORKSPACE_DIR/.sisyphus/evidence/manual-mac-lan-smoke.log}"

mkdir -p "$(dirname "$LOG_PATH")"

{
  printf 'role=host\n'
  printf 'host_listen_port=%s\n' "$PORT"
  printf 'connection_result=WAITING_FOR_ANDROID_CLIENT\n'
  printf 'frame_count_sent=1\n'
  printf 'frame_count_assembled=N/A\n'
  printf 'incomplete_dropped=0\n'
  printf 'fps_estimate=%.2f\n' "$(awk "BEGIN { printf \"%0.2f\", 1 / ($DURATION <= 0 ? 1 : $DURATION) }")"
  printf 'decode_render_availability=N/A_HOST_ENCODE_ONLY\n'
  printf 'error_code=\n'
  (cd "$APP_DIR" && cargo run -q -p beamlink-host --bin BeamLinkHost -- --fake-send --listen-port "$PORT" --duration "$DURATION" --fingerprint-out)
} | tee "$LOG_PATH"

FINGERPRINT="$(awk -F'\"fingerprint\":\"' '/fingerprint/ { split($2, a, "\""); print a[1]; exit }' "$LOG_PATH")"
if [[ -n "$FINGERPRINT" ]]; then
  printf 'fingerprint=%s\n' "$FINGERPRINT" | tee -a "$LOG_PATH"
else
  printf 'fingerprint=UNAVAILABLE\n' | tee -a "$LOG_PATH"
  printf 'error_code=FINGERPRINT_UNAVAILABLE\n' | tee -a "$LOG_PATH"
  exit 2
fi
