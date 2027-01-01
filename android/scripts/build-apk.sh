#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ANDROID_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"

# Only the maintainer checkout has the private key. Other checkouts can
# build a separate debug app. An explicit preview request must fail closed.
GIT_DIR_PATH="$(git -C "$ANDROID_DIR" rev-parse --path-format=absolute --git-common-dir 2>/dev/null || true)"
KEYSTORE="${GIT_DIR_PATH}/walkie-android-signing/preview.p12"
MODE=debug
if [[ -n "$GIT_DIR_PATH" && -f "$KEYSTORE" ]]; then
    MODE=preview
fi
flavor=full
variant=Full
while [[ $# -gt 0 ]]; do
    case "$1" in
        --preview) MODE=preview ;;
        --debug) MODE=debug ;;
        --connected) flavor=connected; variant=Connected ;;
        --clipboard) flavor=clipboard; variant=Clipboard ;;
        --assisted) flavor=assisted; variant=Assisted ;;
        --full) flavor=full; variant=Full ;;
        *) break ;;
    esac
    shift
done
if [[ "$MODE" == preview && ( -z "$GIT_DIR_PATH" || ! -s "$KEYSTORE" ) ]]; then
    echo "Missing Walkie preview keystore. Restore it from backup. No key was generated." >&2
    exit 1
fi

PREPARE_SCRIPT="${SCRIPT_DIR}/prepare-native.sh"
NATIVE_LIB="${ANDROID_DIR}/app/src/main/jniLibs/arm64-v8a/libwalkie_asr.so"
FA_MODEL="${ANDROID_DIR}/app/src/main/assets/models/fa.tzf.gz"
VAD_MODEL="${ANDROID_DIR}/app/src/main/assets/models/silero_vad.onnx.gz"

native_ready() {
    [[ -s "${NATIVE_LIB}" && -s "${FA_MODEL}" && -s "${VAD_MODEL}" ]]
}

if ! native_ready; then
    if [[ ! -f "${PREPARE_SCRIPT}" ]]; then
        echo "ERROR: Missing native artifacts and prepare script not found: ${PREPARE_SCRIPT}" >&2
        echo "Expected non-empty: ${NATIVE_LIB}, ${FA_MODEL}, ${VAD_MODEL}" >&2
        exit 1
    fi

    echo "Native artifacts missing; running ${PREPARE_SCRIPT}..."
    if [[ -x "${PREPARE_SCRIPT}" ]]; then
        "${PREPARE_SCRIPT}"
    else
        bash "${PREPARE_SCRIPT}"
    fi
fi

missing=0
for req in "${NATIVE_LIB}" "${FA_MODEL}" "${VAD_MODEL}"; do
    if [[ ! -s "${req}" ]]; then
        echo "ERROR: Required native artifact missing or empty: ${req}" >&2
        missing=1
    fi
done
if [[ "${missing}" -ne 0 ]]; then
    exit 1
fi

cd "${ANDROID_DIR}"
if [[ "$MODE" == preview ]]; then
    ./gradlew --no-daemon ":app:assemble${variant}Release" "$@"
    exec bash "$SCRIPT_DIR/sign-preview.sh" "$KEYSTORE" "$flavor"
fi

./gradlew --no-daemon ":app:assemble${variant}Debug" "$@"

APK_PATH="${ANDROID_DIR}/app/build/outputs/apk/$flavor/debug/app-$flavor-debug.apk"
if [[ ! -s "${APK_PATH}" ]]; then
    echo "ERROR: Debug APK was not produced at expected path: ${APK_PATH}" >&2
    exit 1
fi

echo "Built debug APK: ${APK_PATH}"
