#!/usr/bin/env bash
# Invoked by build-apk.sh after Gradle exits. Keep credentials out of Gradle.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

keystore="${1:?Missing preview keystore path}"
expected_cert=5d3d449cf755a5f6d31357b961c0790bb0bd95f5bf418ffc3b360e2d0de2f9fb
flavor="${2:-full}"
case "$flavor" in
    full) suffix="" ;;
    connected) suffix="-connected" ;;
    clipboard) suffix="-clipboard" ;;
    assisted) suffix="-assisted" ;;
    *) echo "Unexpected signing flavor" >&2; exit 1 ;;
esac
unsigned="app/build/outputs/apk/$flavor/release/app-$flavor-release-unsigned.apk"
sdk="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Library/Android/sdk}}"
tools="$sdk/build-tools/36.1.0"
if [[ ! -x "$tools/apksigner" ]]; then
    tools="$sdk/build-tools/36.0.0"
fi
if [[ ! -x /usr/bin/security || ! -x "$tools/apksigner" || ! -s "$unsigned" ]]; then
    echo "Expected macOS Keychain, Android Build Tools 36.1.0 or 36.0.0 and an unsigned release APK." >&2
    exit 1
fi

work="$(mktemp -d /tmp/walkie-preview.XXXXXXXX)"
trap 'rm -rf -- "$work"' EXIT
cp "$unsigned" "$work/input.apk"
unsigned="$work/input.apk"
badging="$("$tools/aapt" dump badging "$unsigned")"
version="$(sed -n "s/^package: name='app\.walkie\.android' versionCode='[0-9][0-9]*' versionName='\([^']*\)'.*/\1/p" <<< "$badging")"
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+-preview${suffix}$ || "$badging" == *application-debuggable* ]]; then
    echo "Refusing to sign an unexpected package, version or debuggable APK." >&2
    exit 1
fi

# Reject unexpected packaged code or permissions before requesting the signing key.
python3 tests/verify_privacy.py --flavor "$flavor" --aapt "$tools/aapt" "$unsigned"
expected_asr=962e39ac77c6e51b7c3322d1141938797f2afbd1f3eb29e1ad58e52a4e0ce908
actual_asr="$(unzip -p "$unsigned" lib/arm64-v8a/libwalkie_asr.so | shasum -a 256 | awk '{print $1}')"
if [[ "$actual_asr" != "$expected_asr" ]]; then
    echo "Unexpected preview ASR library. Review the native build before updating its digest." >&2
    exit 1
fi

signed="$work/preview.apk"
# Only the password passes over this pipe. Never put it in argv or logs.
/usr/bin/security find-generic-password -s 'Walkie Android Preview Signing' -a app.walkie.android -w |
    "$tools/apksigner" sign --ks "$keystore" --ks-type PKCS12 \
        --ks-key-alias walkie-preview --ks-pass stdin --v4-signing-enabled false \
        --out "$signed" "$unsigned"

certs="$("$tools/apksigner" verify --print-certs "$signed")"
actual_cert="$(sed -n 's/^Signer #[0-9][0-9]* certificate SHA-256 digest: //p' <<< "$certs")"
if [[ "$actual_cert" != "$expected_cert" ]]; then
    echo "Wrong preview signing certificate. The existing APK was left untouched." >&2
    exit 1
fi
"$tools/zipalign" -c -P 16 4 "$signed"
python3 tests/verify_privacy.py --flavor "$flavor" --aapt "$tools/aapt" "$signed"

mkdir -p ../dist/android
output="../dist/android/Walkie-Android-$version-arm64.apk"
mv -f "$signed" "$output"
echo "Verified preview signing certificate (SHA-256): $actual_cert"
echo "Built signed preview: $output"
