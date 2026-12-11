#!/usr/bin/env bash
# One Gate 1 run: play a clip into the room while --loopback-test captures it.
#
#   gate1-run.sh <clip.wav> <capture seconds> <fixed|measured> <tag>
#
# The capture window is the clip length plus a 0.2 s margin, so the tap the test
# compares against is the clip and nothing else — that matters because the
# harness only allows the one-trailing-word tolerance on taps longer than 10.5 s.
#
# Playback is triggered by the test's own "Speak now" line, not by a guessed
# delay: PowerShell's cold start is seconds long and a fixed delay put the whole
# clip after the capture window.
set -uo pipefail

clip=$1
secs=$2
mode=$3
tag=$4

bin=./target/release/walkie-phase1.exe
mkdir -p .scratch
log=".scratch/$tag.txt"
tap=".scratch/$tag-tap.wav"
ready=".scratch/$tag.player-ready"
go=".scratch/$tag.player-go"

extra=()
if [ "$mode" = fixed ]; then extra+=(--fixed-clock); fi

rm -f "$ready" "$go"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/gate1-play.ps1 \
    -Path "$(cygpath -w "$clip")" \
    -Ready "$(cygpath -w "$ready")" \
    -Go "$(cygpath -w "$go")" >".scratch/$tag.player.txt" 2>&1 &
player=$!

for _ in $(seq 1 1500); do [ -f "$ready" ] && break; sleep 0.02; done
if [ ! -f "$ready" ]; then
    echo "== $tag: the player never became ready (see .scratch/$tag.player.txt)"
    kill "$player" 2>/dev/null
    exit 4
fi

"$bin" --loopback-test --seconds "$secs" --tap "$tap" "${extra[@]}" >"$log" 2>&1 &
runner=$!

for _ in $(seq 1 900); do grep -q "Speak now" "$log" 2>/dev/null && break; sleep 0.005; done
: >"$go"

wait "$runner"
status=$?
wait "$player" 2>/dev/null

echo "== $tag (clip $clip, ${secs}s capture, $mode clock) exit=$status -> $log"
exit "$status"
