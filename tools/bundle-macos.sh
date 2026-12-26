#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Walkie — build and package macOS Apple Silicon (arm64) Walkie.app, .zip, and .dmg.
#
# Environment variables (optional, for Developer ID signing & notarization):
#   VERSION                 Release tag or version string (default: the version in Cargo.toml)
#   SKIP_BUILD              Set to 1 to reuse existing target/release/Walkie
#   AD_HOC_SIGN             Set to 1 to force ad-hoc `-` signing (skip local dev cert, for public releases)
#   MODELS_DIR              Override starter models directory (default: <repo>/models)
#   APPLE_SIGNING_IDENTITY  Developer ID Application identity (ad-hoc `-` if unset)
#   APPLE_ID                Apple ID for xcrun notarytool
#   APPLE_TEAM_ID           Apple Developer Team ID for xcrun notarytool
#   APPLE_APP_PASSWORD      App-specific password for xcrun notarytool
#   APPLE_API_KEY_PATH      App Store Connect .p8 key file (takes precedence over Apple ID)
#   APPLE_API_KEY_ID        App Store Connect key ID
#   APPLE_API_ISSUER_ID     Issuer for a team key; omit for individual keys

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
CRATE_VERSION="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$ROOT/Cargo.toml" | head -1)"
VERSION="${VERSION:-v$CRATE_VERSION}"
if [[ "$VERSION" != "v$CRATE_VERSION" ]]; then
    echo "ERROR: VERSION is $VERSION but Cargo.toml says v$CRATE_VERSION" >&2
    exit 1
fi
SHORT_VERSION="${VERSION#v}"
DIST="$ROOT/dist"
APP="$DIST/Walkie.app"
MODELS_DIR="${MODELS_DIR:-$ROOT/models}"
ENTITLEMENTS="$ROOT/macos/entitlements.plist"

export MACOSX_DEPLOYMENT_TARGET="13.0"

NOTARIZE=0
if [[ -n "${APPLE_API_KEY_PATH:-}${APPLE_API_KEY_ID:-}${APPLE_API_ISSUER_ID:-}" ]]; then
    if [[ -z "${APPLE_SIGNING_IDENTITY:-}" || -z "${APPLE_API_KEY_ID:-}" ||
          ! -f "${APPLE_API_KEY_PATH:-}" || ! -r "${APPLE_API_KEY_PATH:-}" ]]; then
        echo "ERROR: API notarization requires APPLE_SIGNING_IDENTITY, APPLE_API_KEY_ID and a readable APPLE_API_KEY_PATH" >&2
        exit 1
    fi
    NOTARY_ARGS=(--key "$APPLE_API_KEY_PATH" --key-id "$APPLE_API_KEY_ID")
    if [[ -n "${APPLE_API_ISSUER_ID:-}" ]]; then
        NOTARY_ARGS+=(--issuer "$APPLE_API_ISSUER_ID")
    fi
    NOTARIZE=1
elif [[ -n "${APPLE_SIGNING_IDENTITY:-}" && -n "${APPLE_ID:-}" &&
        -n "${APPLE_TEAM_ID:-}" && -n "${APPLE_APP_PASSWORD:-}" ]]; then
    NOTARY_ARGS=(--apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" --password "$APPLE_APP_PASSWORD")
    NOTARIZE=1
fi

echo "=== Walkie macOS ARM64 bundler ($VERSION) ==="

if [[ "${SKIP_BUILD:-0}" != "1" ]]; then
    echo "build  : cargo build --release --bin Walkie (MACOSX_DEPLOYMENT_TARGET=13.0)"
    # Panic messages carry source paths; keep the builder's home folder out of them.
    # The encoded form takes paths with spaces; later mappings win.
    SEP=$'\x1f'
    export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=/build${SEP}--remap-path-prefix=$ROOT=/build/walkie"
    (cd "$ROOT" && cargo build --release --bin Walkie)
fi

TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
BIN="$TARGET_DIR/release/Walkie"
if [[ ! -x "$BIN" ]]; then
    echo "ERROR: binary not found at $BIN" >&2
    exit 1
fi

# Verify arm64 Mach-O and macOS 13.0 minimum deployment target.
file "$BIN"
if ! otool -l "$BIN" | grep -F "minos 13.0" >/dev/null; then
    echo "WARN: expected minos 13.0 in Mach-O load commands:" >&2
    otool -l "$BIN" | grep -A3 LC_BUILD_VERSION || true
fi

# Fetch starter models (verified SHA-256) if not already present.
bash "$ROOT/tools/fetch-models.sh" "$MODELS_DIR"

# Assemble clean Walkie.app bundle.
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources/models"

cp "$BIN" "$APP/Contents/MacOS/Walkie"
chmod +x "$APP/Contents/MacOS/Walkie"

# Copy Info.plist and stamp release version.
cp "$ROOT/macos/Info.plist" "$APP/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $SHORT_VERSION" "$APP/Contents/Info.plist"

# Bundle starter models (fa.tzf, en-ru-uk.tzf, silero_vad.onnx, tinylid.bin).
cp "$MODELS_DIR/fa.tzf"          "$APP/Contents/Resources/models/"
cp "$MODELS_DIR/en-ru-uk.tzf"    "$APP/Contents/Resources/models/"
cp "$MODELS_DIR/silero_vad.onnx" "$APP/Contents/Resources/models/"
cp "$MODELS_DIR/tinylid.bin"     "$APP/Contents/Resources/models/"

# Licence texts travel with every copy (GPL, SIL OFL and MIT all require it).
cp "$ROOT/LICENSE" "$ROOT/THIRD_PARTY_NOTICES.md" "$ROOT/assets/fonts/OFL.txt" "$APP/Contents/Resources/"

# Generate Walkie.icns from assets/tray/TrayIdle.png (padded to square around the visible mark so it never clips or stretches).
TMP_ICON_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_ICON_DIR"' EXIT
ICON_SQ="$TMP_ICON_DIR/square.png"
ICONSET="$TMP_ICON_DIR/Walkie.iconset"
mkdir -p "$ICONSET"
if command -v python3 >/dev/null 2>&1 && python3 -c "import PIL" >/dev/null 2>&1; then
    python3 - "$ROOT/assets/tray/TrayIdle.png" "$ICON_SQ" <<'PY'
import sys
from PIL import Image
im = Image.open(sys.argv[1]).convert("RGBA")
bbox = im.getbbox() or (0, 0, im.width, im.height)
crop = im.crop(bbox)
side = int(round(max(crop.width, crop.height) / 0.84))
sq = Image.new("RGBA", (side, side), (0, 0, 0, 0))
sq.paste(crop, ((side - crop.width) // 2, (side - crop.height) // 2), crop)
sq.resize((1024, 1024), Image.Resampling.LANCZOS).save(sys.argv[2])
PY
else
    sips -p 1536 1536 "$ROOT/assets/tray/TrayIdle.png" --out "$ICON_SQ" >/dev/null
    sips -z 1024 1024 "$ICON_SQ" --out "$ICON_SQ" >/dev/null
fi
for sz in 16 32 128 256 512; do
    sz2=$((sz * 2))
    sips -z "$sz"  "$sz"  "$ICON_SQ" --out "$ICONSET/icon_${sz}x${sz}.png"     >/dev/null
    sips -z "$sz2" "$sz2" "$ICON_SQ" --out "$ICONSET/icon_${sz}x${sz}@2x.png"  >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/Walkie.icns"

# Sign the app bundle.
# Priority:
#   1. Explicit APPLE_SIGNING_IDENTITY (Developer ID + hardened runtime + optional notarization)
#   2. Local self-signed cert ("Walkie Local Dev" or LOCAL_SIGNING_IDENTITY) in Keychain
#      — keeps a stable Designated Requirement across local rebuilds so macOS Accessibility
#        permission is NOT reset every time you rebuild Walkie locally!
#   3. Ad-hoc `-` fallback (changes cdhash on every rebuild)
LOCAL_CERT_NAME="${LOCAL_SIGNING_IDENTITY:-Walkie Local Dev}"
if [[ -n "${APPLE_SIGNING_IDENTITY:-}" ]]; then
    echo "sign   : Developer ID hardened runtime ($APPLE_SIGNING_IDENTITY)"
    codesign --force --deep --options runtime --timestamp \
        --entitlements "$ENTITLEMENTS" \
        --sign "$APPLE_SIGNING_IDENTITY" \
        "$APP"
elif [[ "${AD_HOC_SIGN:-0}" == "1" ]]; then
    echo "sign   : ad-hoc signature (AD_HOC_SIGN=1)"
    codesign --force --deep --sign - "$APP"
elif security find-identity -v -p codesigning 2>/dev/null | grep -F "\"$LOCAL_CERT_NAME\"" >/dev/null; then
    echo "sign   : local stable identity ($LOCAL_CERT_NAME)"
    codesign --force --deep \
        --entitlements "$ENTITLEMENTS" \
        --sign "$LOCAL_CERT_NAME" \
        "$APP"
else
    echo "sign   : ad-hoc signature (create a local '$LOCAL_CERT_NAME' code-signing cert or set APPLE_SIGNING_IDENTITY to keep TCC permissions across rebuilds)"
    codesign --force --deep --sign - "$APP"
fi

codesign --verify --deep --strict --verbose=2 "$APP"

# Notarize and staple the app BEFORE creating final release ZIP and DMG.
if [[ "$NOTARIZE" == "1" ]]; then
    NOTARY_TMP_ZIP="$TMP_ICON_DIR/Walkie-notary.zip"
    echo "notary : submitting temporary ZIP for Walkie.app"
    ditto -c -k --keepParent "$APP" "$NOTARY_TMP_ZIP"
    xcrun notarytool submit "$NOTARY_TMP_ZIP" "${NOTARY_ARGS[@]}" --wait
    echo "staple : stapling Walkie.app"
    xcrun stapler staple "$APP"
    xcrun stapler validate "$APP"
fi

# Create final release ZIP (from stapled app if notarized).
RELEASE_ZIP="$DIST/Walkie-${VERSION}-macos-arm64.zip"
rm -f "$RELEASE_ZIP"
ditto -c -k --keepParent "$APP" "$RELEASE_ZIP"

# Create drag-and-drop DMG with /Applications symlink.
RELEASE_DMG="$DIST/Walkie-${VERSION}-macos-arm64.dmg"
DMG_STAGE="$TMP_ICON_DIR/dmg-stage"
mkdir -p "$DMG_STAGE"
cp -R "$APP" "$DMG_STAGE/Walkie.app"
ln -s /Applications "$DMG_STAGE/Applications"
cp "$ROOT/LICENSE" "$DMG_STAGE/LICENSE.txt"
rm -f "$RELEASE_DMG"
hdiutil create -volname "Walkie" \
    -srcfolder "$DMG_STAGE" \
    -ov -format UDZO \
    "$RELEASE_DMG"

if [[ "$NOTARIZE" == "1" ]]; then
    echo "sign   : signing DMG"
    codesign --force --timestamp --sign "$APPLE_SIGNING_IDENTITY" "$RELEASE_DMG"
    echo "notary : submitting DMG"
    xcrun notarytool submit "$RELEASE_DMG" "${NOTARY_ARGS[@]}" --wait
    echo "staple : stapling DMG"
    xcrun stapler staple "$RELEASE_DMG"
    xcrun stapler validate "$RELEASE_DMG"
fi

echo "=== Done ==="
ls -lh "$RELEASE_ZIP" "$RELEASE_DMG"
