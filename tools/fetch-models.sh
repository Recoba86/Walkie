#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Walkie — starter model fetcher for macOS / Linux (en-fa.tzf, silero_vad.onnx, tinylid.bin).
# Pins exact upstream commits matching Cargo.toml and verifies SHA-256 checksums before gunzip.

set -euo pipefail

OUT_DIR="${1:-$(cd "$(dirname "$0")/.." && pwd)/models}"
mkdir -p "$OUT_DIR"

TINYASR_BASE="https://raw.githubusercontent.com/dkaraush/tinyasr/5ee3fa3c24119d34ef9789da3b27111e1c1d40c8/models"
TINYLID_URL="https://raw.githubusercontent.com/dkaraush/tinylid/64739ceb84a49d2b57bf2b017ac5a70cb6659a4f/tinylid.bin.gz"

sha256_file() {
    if command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{print $1}'
    else
        sha256sum "$1" | awk '{print $1}'
    fi
}

fetch_one() {
    local name="$1"
    local url="$2"
    local expected="$3"
    local dest="$OUT_DIR/$name"
    local gz="$OUT_DIR/$name.gz.part"
    local tmp="$OUT_DIR/$name.part"

    if [[ -f "$dest" ]]; then
        echo "skip   : $name (exists)"
        return
    fi

    echo "fetch  : $url"
    curl -fsSL --retry 3 --connect-timeout 15 "$url" -o "$gz"
    local actual
    actual="$(sha256_file "$gz")"
    if [[ "$actual" != "$expected" ]]; then
        rm -f "$gz"
        echo "ERROR  : SHA-256 mismatch for $name.gz (expected $expected, got $actual)" >&2
        exit 1
    fi
    echo "gunzip : $name"
    gzip -dc "$gz" > "$tmp"
    mv -f "$tmp" "$dest"
    rm -f "$gz"
}

fetch_one "silero_vad.onnx" "$TINYASR_BASE/silero_vad.onnx.gz" "4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13"
fetch_one "en-fa.tzf"       "$TINYASR_BASE/en-fa.tzf.gz"       "026ec5da9f9eede7619f2c18e1fe2766a389dd6368f998572d2edc7cb9e36411"
fetch_one "tinylid.bin"     "$TINYLID_URL"                     "bdbe2aa4284e50a3e925e9d691288dfc1a5e30ae17a4239683029a191ba773c5"

ls -lh "$OUT_DIR/en-fa.tzf" "$OUT_DIR/silero_vad.onnx" "$OUT_DIR/tinylid.bin"
