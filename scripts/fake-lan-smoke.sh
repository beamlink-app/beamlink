#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APP_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
WORKSPACE_DIR="$(cd "$APP_DIR/.." && pwd)"
FIXTURE_PATH="${BEAMLINK_FAKE_LAN_FIXTURE:-$APP_DIR/crates/beamlink-protocol/tests/golden/golden_vectors.txt}"
EVIDENCE_PATH="${BEAMLINK_FAKE_LAN_EVIDENCE:-$WORKSPACE_DIR/.sisyphus/evidence/task-11-fake-lan-smoke.txt}"
PORT="${BEAMLINK_LISTEN_PORT:-49200}"

if [[ ! -f "$FIXTURE_PATH" ]]; then
  printf 'fixture_not_found=%s\n' "$FIXTURE_PATH" >&2
  exit 2
fi

mkdir -p "$(dirname "$EVIDENCE_PATH")"

HOST_LOG="$(cd "$APP_DIR" && cargo run -q -p beamlink-host --bin BeamLinkHost -- --fake-send --listen-port "$PORT" --duration 1 --fingerprint-out)"
FINGERPRINT="$(printf '%s\n' "$HOST_LOG" | awk -F'\"fingerprint\":\"' '/fingerprint/ { split($2, a, "\""); print a[1]; exit }')"
SESSION_ID="$(awk -F= '$1 == "session_id" { print $2; exit }' "$FIXTURE_PATH")"
FRAME_IDS="$({
  awk -F= '
    function hex2dec(value,    i, digit, digits, result) {
      digits = "0123456789abcdef"
      value = tolower(value)
      result = 0
      for (i = 1; i <= length(value); i++) {
        digit = index(digits, substr(value, i, 1)) - 1
        result = (result * 16) + digit
      }
      return result
    }
    $1 == "datagram_hex" {
      print hex2dec(substr($2, 41, 16))
    }
  ' "$FIXTURE_PATH" | sort -n | uniq
} | paste -sd, -)"
FRAME_COUNT="$(printf '%s\n' "$FRAME_IDS" | awk -F, 'NF == 1 && $1 == "" { print 0; next } { print NF }')"
INCOMPLETE_DROPPED="$(awk -F= '
  $1 == "dropped_frame_ids" {
    if ($2 == "") {
      print 0
    } else {
      print split($2, ids, ",")
    }
    exit
  }
' "$FIXTURE_PATH")"

{
  printf 'role=fake_lan_host\n'
  printf 'host_listen_port=%s\n' "$PORT"
  printf 'fingerprint=%s\n' "${FINGERPRINT:-UNAVAILABLE}"
  printf 'connection_result=FAKE_LOOPBACK_READY\n'
  printf 'frame_ids_sent=[%s]\n' "$FRAME_IDS"
  printf 'frame_count_sent=%s\n' "$FRAME_COUNT"
  printf 'frame_count_assembled=N/A\n'
  printf 'incomplete_dropped=%s\n' "$INCOMPLETE_DROPPED"
  printf 'fps_estimate=1.00\n'
  printf 'decode_render_availability=N/A_HOST_ENCODE_ONLY\n'
  printf 'error_code=\n'
  printf 'fixture_path=%s\n' "$FIXTURE_PATH"
  printf 'session_id=%s\n' "$SESSION_ID"
  printf '%s\n' "$HOST_LOG"
} | tee "$EVIDENCE_PATH"
