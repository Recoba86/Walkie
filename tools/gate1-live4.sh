#!/usr/bin/env bash
# Gate 1, four captures back to back, no prompts and nothing to watch.
#
#   bash tools/gate1-live4.sh
#
# Someone talks continuously into the microphone while this runs; every capture
# window is fixed, so the tap is exactly the capture length (10.2 s stays under
# the harness's 10.5 s boundary and gets the strict rule; 30.2 s gets the
# one-word tail tolerance). Gaps between windows are a second or two of decoding
# where audio is not recorded, which is fine: the next window starts mid-speech.
#
# The first window is a smoke test. If continuous speech produces no words, the
# rest are worthless, so the script stops instead of recording three more.
set -uo pipefail

bin=./target/release/walkie-phase1.exe
mkdir -p .scratch

run() {
    local secs=$1 mode=$2 tag=$3
    local extra=()
    [ "$mode" = fixed ] && extra+=(--fixed-clock)
    echo "### $tag — capturing ${secs}s now"
    "$bin" --loopback-test --seconds "$secs" --tap ".scratch/$tag-tap.wav" \
        "${extra[@]}" >".scratch/$tag.txt" 2>&1
    local status=$?
    echo "### $tag exit=$status"
    grep -E "^live|^wav " ".scratch/$tag.txt" || true
    if ! grep -qE "^live +: [1-9]" ".scratch/$tag.txt"; then
        echo "### $tag captured no words — stopping"
        return 1
    fi
    sleep 1.5
    return 0
}

# The first two windows are short and may catch a pause; only give up when both
# of them are empty, so a late start costs 20 s instead of the whole session.
run 10.2 measured gate1-10s-measured; e1=$?
run 10.2 fixed gate1-10s-fixed; e2=$?
if [ "$e1" -ne 0 ] && [ "$e2" -ne 0 ]; then
    echo "### both 10 s windows empty — stopping before the 30 s ones"
    exit 3
fi
run 30.2 measured gate1-30s-measured; e3=$?
run 30.2 fixed gate1-30s-fixed; e4=$?

echo "### ALL FOUR RUNS FINISHED (empty windows: $e1$e2$e3$e4)"
