#!/bin/bash
#
# terminal-fixture.sh — deterministic terminal behaviour generator (guide §43).
#
# Runs inside any BeamLink terminal session (or a plain Mac terminal) to
# exercise the terminal engine WITHOUT external agents/APIs. Use for manual
# E2E checks of renderer correctness.
#
# Modes:
#   --primary-scroll N   print N numbered lines (scrollback depth test)
#   --alternate-screen   vim-less alt-screen app with redraw (less fallback)
#   --mouse-report       enable SGR mouse reporting, echo reports until key
#   --bracketed-paste    enable bracketed paste, echo what arrives
#   --cursor-mode        exercise DECCKM application cursor keys
#   --wide-char          CJK/한글/emoji/combining grid alignment
#   --rapid-redraw       30s of high-frequency redraws (backpressure)
#   --title-osc          OSC 0/2 title churn + BEL
#   --all                run all sequentially with banners
#

set -u
ESC=$'\x1b'

banner() { printf '\n=== FIXTURE: %s ===\n' "$1"; }

primary-scroll() {
    local n=${1:-50000}
    seq 1 "$n"
}

alternate-screen() {
    printf '%s[?1049h' "$ESC"          # enter alt screen
    printf '%s[2J%s[H' "$ESC" "$ESC"
    local i
    for i in $(seq 1 20); do
        printf '%s[H%s[36mALT SCREEN FRAME %d (%s)\a%s[2K' "$ESC" "$ESC" "$i" "$(date +%T)" "$ESC"
        sleep 0.3
    done
    printf '%s[?1049l' "$ESC"          # leave alt screen
    echo "back on primary screen"
}

mouse-report() {
    printf '%s[?1000h%s[?1006h' "$ESC" "$ESC"   # basic + SGR mouse
    echo "click/drag anywhere; SGR reports print below. Ctrl+C to exit."
    local line
    while IFS= read -r -s -n 1 -d 'm' line; do
        printf 'mouse: %s%s m\n' "$ESC[M-stripped" ""
        read -r -s -t 0.05 tail || true
        printf 'mouse event: %s%s\n' "${line}" "${tail}"
        [[ "$line" == "$ESC" ]] && break
    done
    printf '%s[?1006l%s[?1000l' "$ESC" "$ESC"
}

bracketed-paste() {
    printf '%s[?2004h' "$ESC"
    echo "paste something now (Ctrl+C to stop). Bracketed payload echoes between markers:"
    local chunk marker="OK"
    IFS= read -r -s -d $'\x1b' chunk || true   # until ESC (201~ start)
    read -r -s -t 1 tail || true
    printf 'PASTED_START[%s%s]PASTED_END\n' "${chunk#[}" "${tail}"
    printf '%s[?2004l' "$ESC"
}

cursor-mode() {
    printf '%s[?1h' "$ESC"
    echo "application cursor keys ON: arrow presses should emit ESC-O-x sequences (raw stdin). Enter to stop."
    local key
    IFS= read -rsn3 -t 10 key || true
    printf 'got bytes:'
    printf ' %02x' "'${key:0:1}" "'${key:1:1}" "'${key:2:1}" 2>/dev/null || true
    echo
    printf '%s[?1l' "$ESC"
}

wide-char() {
    echo "한글 조합형: 가나다라마바사"
    echo "日本語: 全文字幅テスト"
    echo "中文: 双角字符对齐"
    echo "emoji: 😀😃😄🚀 (VS16)"
    echo "combining: éñ ズ゜ a\u0301\u0302"
    echo "mixed: abc한글def😀ghi"
    printf 'alignment check rows:\n'
    local i
    for i in $(seq 1 12); do printf '한글%02d|1234567890\n' "$i"; done
}

rapid-redraw() {
    echo "60fps-ish redraw for 30s — watch for UI freeze / memory growth (guide §15, Test 8)"
    local end=$((SECONDS + 30))
    while (( SECONDS < end )); do
        printf '%s[1;%dH%s[46m %s%s[0m' "$ESC" $((RANDOM % 60 + 1)) "$ESC" "$RANDOM" "$ESC"
    done
    printf '%s[2J%s[H' "$ESC" "$ESC"
}

title-osc() {
    local i
    for i in 1 2 3; do
        printf '%s]0;BeamLink fixture %d%s' "$ESC" "$i" "$BEL"
        printf '\a'
        sleep 0.4
    done
    echo "title churned + BEL rang (if audio on)"
}

BEL=$'\a'

run_all() {
    banner "primary-scroll 10000"; primary-scroll 10000
    banner "wide-char"; wide-char
    banner "alternate-screen"; alternate-screen
    banner "title-osc"; title-osc
    banner "bracketed-paste (10s window)"; timeout 10 bash "$0" --bracketed-paste || true
    banner "cursor-mode (10s window)"; timeout 10 bash "$0" --cursor-mode || true
    banner "mouse-report (10s window)"; timeout 10 bash "$0" --mouse-report || true
    banner "done — run --rapid-redraw manually (30s interactive)"
}

case "${1:-}" in
    --primary-scroll) primary-scroll "${2:-50000}" ;;
    --alternate-screen) alternate-screen ;;
    --mouse-report) mouse-report ;;
    --bracketed-paste) bracketed-paste ;;
    --cursor-mode) cursor-mode ;;
    --wide-char) wide-char ;;
    --rapid-redraw) rapid-redraw ;;
    --title-osc) title-osc ;;
    --all) run_all ;;
    *) grep '^#   ' "$0" | sed 's/^#   //' ;;
esac
