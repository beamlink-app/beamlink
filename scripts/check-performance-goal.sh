#!/bin/bash
#
# check-performance-goal.sh — evaluates a host performance log against the
# product targets (WON-117).
#
# Reads a session CSV written by HostPerformanceLogger
# (~/Library/Logs/BeamLink/performance/host_*.csv) and reports whether the
# session met the targets, so "is this build good enough to ship" is a command
# instead of eyeballing a spreadsheet.
#
# Targets (edit here if the goal posts move):
#   FPS         sustained at-or-above TARGET_FPS during the active window
#   Bitrate     stays above TARGET_BITRATE_MBPS (i.e. not throttled into mush)
#   CPU         average below TARGET_CPU_PERCENT (host not the bottleneck)
#   Dropped     no more than TARGET_MAX_DROPPED frames dropped
#
# Usage: scripts/check-performance-goal.sh [path/to/host_xxx.csv]
#   With no argument, analyzes the most recent session log.

set -euo pipefail

TARGET_FPS=55
TARGET_BITRATE_MBPS=2.0
TARGET_CPU_PERCENT=70
TARGET_MAX_DROPPED=50

LOG_DIR="$HOME/Library/Logs/BeamLink/performance"

if [ $# -ge 1 ]; then
    CSV="$1"
else
    CSV="$(ls -t "$LOG_DIR"/host_*.csv 2>/dev/null | head -1 || true)"
fi

if [ -z "${CSV:-}" ] || [ ! -f "$CSV" ]; then
    echo "❌ No performance log found. Run a real session first."
    exit 1
fi

echo "📊 Analyzing: $(basename "$CSV")"
echo

# Columns: timestamp,elapsed_sec,cpu_percent,memory_mb,fps,bitrate_mbps,
#          connected_clients,encode_latency_ms,capture_latency_ms,dropped_frames,network_errors
awk -F',' -v fps_goal="$TARGET_FPS" -v br_goal="$TARGET_BITRATE_MBPS" \
    -v cpu_goal="$TARGET_CPU_PERCENT" -v drop_goal="$TARGET_MAX_DROPPED" '
function check(name, value, goal, op) {
    pass = (op == ">=") ? (value >= goal) : (value <= goal)
    if (pass) {
        printf "  ✅ %-14s %.1f %s %.0f\n", name, value, op, goal
    } else {
        printf "  ❌ %-14s %.1f %s %.0f  (missed)\n", name, value, op, goal
    }
    return pass
}
NR == 1 { next }                          # header
{
    samples++
    cpu += $3
    if ($3 > max_cpu) max_cpu = $3
    fps_sum += $5
    if ($5 < min_fps || samples == 1) min_fps = $5
    br_sum += $6
    if ($6 > max_br) max_br = $6
    if ($10 > max_drop) max_drop = $10
    # Count rows where the stream was actually active (bitrate > 0)
    if ($6 > 0) { active++; active_fps += $5; active_br += $6 }
}
END {
    if (samples == 0) { print "❌ Log is empty"; exit 1 }

    avg_cpu = cpu / samples
    avg_fps = fps_sum / samples
    avg_br = br_sum / samples
    avg_active_fps = active > 0 ? active_fps / active : 0
    avg_active_br = active > 0 ? active_br / active : 0

    printf "Session: %d samples (%d active)\n", samples, active
    printf "  CPU      avg %.0f%%  max %.0f%%\n", avg_cpu, max_cpu
    printf "  FPS      avg %.0f    min %.0f\n", avg_fps, min_fps
    printf "  Bitrate  avg %.1f Mbps  max %.1f Mbps\n", avg_br, max_br
    printf "  Active   fps %.0f  br %.1f Mbps\n", avg_active_fps, avg_active_br
    printf "  Dropped  %d\n", max_drop
    print ""

    fails = 0
    if (!check("FPS", avg_active_fps, fps_goal, ">=")) fails++
    if (!check("Bitrate", avg_active_br, br_goal, ">=")) fails++
    if (!check("CPU", avg_cpu, cpu_goal, "<=")) fails++
    if (!check("Dropped frames", max_drop, drop_goal, "<=")) fails++

    print ""
    if (fails == 0) { printf "✅ PASS — targets met (fps>=%.0f, br>=%.1fMbps, cpu<=%.0f%%, drop<=%d)\n", fps_goal, br_goal, cpu_goal, drop_goal }
    else { printf "❌ FAIL — %d target(s) missed\n", fails }
}
' "$CSV"
