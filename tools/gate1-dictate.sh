#!/usr/bin/env bash
# Gate 1 on this machine: four captures, dictated live into the microphone.
#
#   bash tools/gate1-dictate.sh
#
# Each run is a fixed window, so the tap written by the test is exactly the
# capture length: 10.2 s taps still fall under the harness's 10.5 s boundary and
# therefore get the strict no-tolerance rule, and 30.2 s taps get the one-word
# tail tolerance the plan allows. Speak as soon as the test prints "Speak now".
#
# The first run is a smoke test: if the dictation produced no words the script
# stops, rather than asking for three more recordings that cannot pass.
set -uo pipefail

bin=./target/release/walkie-phase1.exe
mkdir -p .scratch
text=tools/gate1-dictation.txt

run() {
    local secs=$1 mode=$2 tag=$3
    local extra=()
    [ "$mode" = fixed ] && extra+=(--fixed-clock)
    echo
    echo "================================================================"
    echo " $tag — speak for ${secs} s from the text below"
    echo ""
    echo " >>> START READING ALOUD the moment 'Speak now' appears <<<"
    echo " >>> The window closes by itself after ${secs} s.      <<<"
    echo ""
    echo " starting in 15 s — get ready ..."
    echo "================================================================"
    cat "$text"
    echo "================================================================"
    sleep 15
    "$bin" --loopback-test --seconds "$secs" --tap ".scratch/$tag-tap.wav" \
        "${extra[@]}" 2>&1 | tee ".scratch/$tag.txt"
    if ! grep -qE "^live +: [1-9]" ".scratch/$tag.txt"; then
        echo
        echo "### $tag committed no words — stopping here."
        echo "### Check the microphone is unmuted and close to your mouth."
        return 1
    fi
    sleep 2
    return 0
}

run 10.2 measured gate1-10s-measured || { echo "stopped after the first run"; exit 3; }
run 10.2 fixed gate1-10s-fixed || exit 4
run 30.2 measured gate1-30s-measured || exit 5
run 30.2 fixed gate1-30s-fixed || exit 6

echo
echo "=== all four runs finished — tell Buffy, the results are in .scratch/gate1-*.txt"
