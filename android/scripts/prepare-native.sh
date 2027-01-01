#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Repeatable native build & model preparation script for Walkie Android offline Persian ASR.
# Produces:
#   - android/app/src/main/jniLibs/arm64-v8a/libwalkie_asr.so (16 KB ELF page-aligned)
#   - android/app/src/main/assets/models/fa.tzf.gz            (verified SHA-256 + Git blob SHA-1)
#   - android/app/src/main/assets/models/silero_vad.onnx.gz   (verified SHA-256 + Git blob SHA-1)
#
# Usage:
#   ./android/scripts/prepare-native.sh [--models-only | --build-only]
#
# Environment overrides:
#   ANDROID_NDK_HOME / ANDROID_NDK_ROOT / NDK_HOME / ANDROID_HOME / ANDROID_SDK_ROOT
#   WALKIE_ANDROID_API         (default: 33)
#   WALKIE_TINYASR_CACHE_DIR   (optional directory containing pre-fetched tinyasr models/)

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
ANDROID_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
REPO_ROOT="$(cd "$ANDROID_DIR/.." && pwd)"
NATIVE_DIR="$ANDROID_DIR/native"
JNILIBS_DIR="$ANDROID_DIR/app/src/main/jniLibs/arm64-v8a"
ASSETS_DIR="$ANDROID_DIR/app/src/main/assets/models"
OUT_SO="$JNILIBS_DIR/libwalkie_asr.so"

TARGET_TRIPLE="aarch64-linux-android"
ANDROID_API="${WALKIE_ANDROID_API:-33}"

# Pinned to exact tinyasr revision and hashes in src/langs.rs and Cargo.toml.
TINYASR_COMMIT="169abbc3984a909935e89b4b538fa70844863233"
TINYASR_RAW_BASE="https://raw.githubusercontent.com/dkaraush/tinyasr/${TINYASR_COMMIT}/models"

FA_GZ_NAME="fa.tzf.gz"
FA_GZ_SHA256="aaec798b1752cac92070a21f76ade1eb5773d118990345006f92891978a81514"
FA_GZ_GIT_BLOB="548616f1c77cf1bc24e23b851b1d4f83310f2871"

VAD_GZ_NAME="silero_vad.onnx.gz"
VAD_GZ_SHA256="4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13"
VAD_GZ_GIT_BLOB="a7c248644718ed29544de783889463a292995045"

DO_MODELS=1
DO_BUILD=1

for arg in "$@"; do
    case "$arg" in
        --models-only)
            DO_BUILD=0
            ;;
        --build-only)
            DO_MODELS=0
            ;;
        -h|--help)
            sed -n '2,18p' "$0" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *)
            echo "ERROR: unknown argument: $arg" >&2
            exit 2
            ;;
    esac
done

sha256_file() {
    if command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{print $1}'
    else
        sha256sum "$1" | awk '{print $1}'
    fi
}

git_blob_sha1_file() {
    if command -v git >/dev/null 2>&1; then
        git hash-object "$1"
    elif command -v python3 >/dev/null 2>&1; then
        python3 - "$1" <<'PY'
import hashlib, os, sys
path = sys.argv[1]
size = os.path.getsize(path)
h = hashlib.sha1(f"blob {size}\0".encode())
with open(path, "rb") as f:
    for chunk in iter(lambda: f.read(1 << 20), b""):
        h.update(chunk)
print(h.hexdigest())
PY
    else
        echo "ERROR: neither git nor python3 is available to compute git blob SHA-1" >&2
        exit 1
    fi
}

verify_pins_against_langs_rs() {
    local langs_rs="$REPO_ROOT/src/langs.rs"
    if [[ ! -f "$langs_rs" ]]; then
        return 0
    fi
    for expected in \
        "$TINYASR_COMMIT" \
        "$FA_GZ_SHA256" \
        "$FA_GZ_GIT_BLOB" \
        "$VAD_GZ_SHA256" \
        "$VAD_GZ_GIT_BLOB"; do
        if ! grep -Fq "$expected" "$langs_rs"; then
            echo "ERROR: pinned hash/commit '$expected' does not match $langs_rs" >&2
            exit 1
        fi
    done
    echo "verify : pinned tinyasr rev & model SHAs match src/langs.rs"
}

verify_model_file() {
    local path="$1"
    local expected_sha256="$2"
    local expected_blob="$3"

    [[ -f "$path" ]] || return 1
    local got_sha256 got_blob
    got_sha256="$(sha256_file "$path")"
    [[ "$got_sha256" == "$expected_sha256" ]] || return 1
    got_blob="$(git_blob_sha1_file "$path")"
    [[ "$got_blob" == "$expected_blob" ]] || return 1
    gzip -t "$path" >/dev/null 2>&1 || return 1
    return 0
}

find_local_cached_model() {
    local name="$1"
    local candidates=()

    if [[ -n "${WALKIE_TINYASR_CACHE_DIR:-}" ]]; then
        candidates+=("$WALKIE_TINYASR_CACHE_DIR/$name" "$WALKIE_TINYASR_CACHE_DIR/models/$name")
    fi

    local cargo_home="${CARGO_HOME:-$HOME/.cargo}"
    local short_rev="${TINYASR_COMMIT:0:7}"
    local dir
    for dir in "$cargo_home"/git/checkouts/tinyasr-*/"$short_rev"/models \
               "$cargo_home"/git/checkouts/tinyasr-*/*/models; do
        if [[ -f "$dir/$name" ]]; then
            candidates+=("$dir/$name")
        fi
    done

    local c
    for c in "${candidates[@]}"; do
        if [[ -f "$c" ]]; then
            printf '%s\n' "$c"
            return 0
        fi
    done
    return 1
}

prepare_model_asset() {
    local name="$1"
    local expected_sha256="$2"
    local expected_blob="$3"
    local dest="$ASSETS_DIR/$name"
    local tmp="$ASSETS_DIR/.${name}.part.$$"

    mkdir -p "$ASSETS_DIR"

    if verify_model_file "$dest" "$expected_sha256" "$expected_blob"; then
        echo "skip   : $name (verified SHA-256 + Git blob SHA-1)"
        return 0
    fi

    rm -f "$tmp"

    local cached=""
    if cached="$(find_local_cached_model "$name" || true)" && [[ -n "$cached" ]]; then
        if verify_model_file "$cached" "$expected_sha256" "$expected_blob"; then
            echo "copy   : $name (from verified local tinyasr cache)"
            if ! cp "$cached" "$tmp"; then
                rm -f "$tmp"
                exit 1
            fi
            mv -f "$tmp" "$dest"
            return 0
        fi
    fi

    local url="${TINYASR_RAW_BASE}/${name}"
    echo "fetch  : $url"
    if ! curl -fsSL --retry 3 --connect-timeout 20 "$url" -o "$tmp"; then
        rm -f "$tmp"
        exit 1
    fi

    local got_sha256 got_blob
    got_sha256="$(sha256_file "$tmp")"
    if [[ "$got_sha256" != "$expected_sha256" ]]; then
        rm -f "$tmp"
        echo "ERROR: SHA-256 mismatch for $name (expected $expected_sha256, got $got_sha256)" >&2
        exit 1
    fi
    got_blob="$(git_blob_sha1_file "$tmp")"
    if [[ "$got_blob" != "$expected_blob" ]]; then
        rm -f "$tmp"
        echo "ERROR: Git blob SHA-1 mismatch for $name (expected $expected_blob, got $got_blob)" >&2
        exit 1
    fi
    if ! gzip -t "$tmp"; then
        rm -f "$tmp"
        exit 1
    fi
    mv -f "$tmp" "$dest"
    echo "ready  : $dest (verified SHA-256 + Git blob SHA-1)"
}

detect_ndk() {
    local candidate
    for candidate in \
        "${ANDROID_NDK_HOME:-}" \
        "${ANDROID_NDK_ROOT:-}" \
        "${NDK_HOME:-}"; do
        if [[ -n "$candidate" && -d "$candidate/toolchains/llvm/prebuilt" ]]; then
            printf '%s\n' "$candidate"
            return 0
        fi
    done

    local sdk_root
    for sdk_root in \
        "${ANDROID_HOME:-}" \
        "${ANDROID_SDK_ROOT:-}" \
        "$HOME/Library/Android/sdk" \
        "$HOME/Android/Sdk" \
        "/opt/homebrew/share/android-commandlinetools"; do
        if [[ -n "$sdk_root" && -d "$sdk_root/ndk" ]]; then
            local latest
            latest="$(ls -1 "$sdk_root/ndk" 2>/dev/null | sort -V | tail -n 1 || true)"
            if [[ -n "$latest" && -d "$sdk_root/ndk/$latest/toolchains/llvm/prebuilt" ]]; then
                printf '%s\n' "$sdk_root/ndk/$latest"
                return 0
            fi
        fi
    done

    return 1
}

detect_prebuilt_dir() {
    local ndk="$1"
    local prebuilt_root="$ndk/toolchains/llvm/prebuilt"
    local host_tag
    for host_tag in darwin-arm64 darwin-x86_64 linux-x86_64 linux-aarch64; do
        if [[ -d "$prebuilt_root/$host_tag/bin" ]]; then
            printf '%s\n' "$prebuilt_root/$host_tag"
            return 0
        fi
    done
    return 1
}

verify_so() {
    local so_path="$1"
    local readelf="$2"

    echo "verify : $so_path"

    local header
    header="$("$readelf" -h "$so_path")"
    if ! grep -Eq 'Class:[[:space:]]+ELF64' <<<"$header"; then
        echo "ERROR: $so_path is not ELF64" >&2
        exit 1
    fi
    if ! grep -Eq 'Machine:[[:space:]]+AArch64' <<<"$header"; then
        echo "ERROR: $so_path is not AArch64" >&2
        exit 1
    fi

    # Verify every PT_LOAD segment has >= 16 KB (0x4000) page alignment.
    local phdrs
    phdrs="$("$readelf" -lW "$so_path")"
    local load_count=0
    while IFS= read -r line; do
        if [[ "$line" =~ ^[[:space:]]*LOAD[[:space:]] ]]; then
            load_count=$((load_count + 1))
            local align_hex="${line##* }"
            local align_dec=$((align_hex))
            if (( align_dec < 16384 || align_dec % 16384 != 0 )); then
                echo "ERROR: PT_LOAD segment is not 16 KB aligned: $line" >&2
                exit 1
            fi
        fi
    done <<<"$phdrs"

    if (( load_count == 0 )); then
        echo "ERROR: no PT_LOAD segments found in $so_path" >&2
        exit 1
    fi
    echo "ok     : ELF64 AArch64 with $load_count PT_LOAD segment(s), all 16 KB aligned"

    # Verify JNI exports exist.
    local syms
    syms="$("$readelf" --dyn-syms -W "$so_path")"
    for sym in \
        "Java_app_walkie_android_PersianRecognizer_nativeInit" \
        "Java_app_walkie_android_PersianRecognizer_nativeTranscribe"; do
        if ! grep -Fq "$sym" <<<"$syms"; then
            echo "ERROR: missing required JNI export: $sym" >&2
            exit 1
        fi
    done
    echo "ok     : required JNI symbols exported"

    # Verify only standard Android NDK system libraries are needed.
    local dynamic
    dynamic="$("$readelf" -d "$so_path")"
    local needed
    needed="$(grep '(NEEDED)' <<<"$dynamic" | sed -E 's/.*\[(.*)\].*/\1/' || true)"
    while IFS= read -r lib; do
        [[ -z "$lib" ]] && continue
        case "$lib" in
            libc.so|libdl.so|libm.so|liblog.so|libandroid.so)
                ;;
            *)
                echo "ERROR: unexpected dynamic library dependency: $lib" >&2
                exit 1
                ;;
        esac
    done <<<"$needed"
    echo "ok     : dynamic dependencies: $(tr '\n' ' ' <<<"$needed" | xargs)"
}

build_native_library() {
    if ! command -v cargo >/dev/null 2>&1 || ! command -v rustc >/dev/null 2>&1; then
        echo "ERROR: cargo/rustc not found on PATH." >&2
        exit 1
    fi

    # Confirm the Rust Android target stdlib is installed.
    local sysroot
    sysroot="$(rustc --print sysroot)"
    if [[ ! -d "$sysroot/lib/rustlib/$TARGET_TRIPLE/lib" ]]; then
        echo "ERROR: Rust target '$TARGET_TRIPLE' is not installed in sysroot $sysroot" >&2
        echo "Install it with: rustup target add $TARGET_TRIPLE" >&2
        exit 1
    fi

    local ndk
    if ! ndk="$(detect_ndk)"; then
        echo "ERROR: Android NDK not found. Set ANDROID_NDK_HOME or install NDK 27+ (e.g. ndk;27.3.13750724)." >&2
        exit 1
    fi

    local prebuilt
    if ! prebuilt="$(detect_prebuilt_dir "$ndk")"; then
        echo "ERROR: could not find LLVM prebuilt toolchain inside NDK: $ndk" >&2
        exit 1
    fi

    local clang="$prebuilt/bin/${TARGET_TRIPLE}${ANDROID_API}-clang"
    local llvm_ar="$prebuilt/bin/llvm-ar"
    local llvm_readelf="$prebuilt/bin/llvm-readelf"

    if [[ ! -x "$clang" ]]; then
        echo "ERROR: Android clang linker not found at: $clang" >&2
        exit 1
    fi
    if [[ ! -x "$llvm_readelf" ]]; then
        echo "ERROR: llvm-readelf not found at: $llvm_readelf" >&2
        exit 1
    fi

    echo "ndk    : $ndk"
    echo "linker : $clang"
    echo "build  : $NATIVE_DIR -> $TARGET_TRIPLE (release, 16 KB page alignment)"

    CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$clang" \
    CC_aarch64_linux_android="$clang" \
    AR_aarch64_linux_android="$llvm_ar" \
    CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-z,common-page-size=16384" \
    cargo build \
        --manifest-path "$NATIVE_DIR/Cargo.toml" \
        --release \
        --target "$TARGET_TRIPLE"

    local target_dir="${CARGO_TARGET_DIR:-$NATIVE_DIR/target}"
    local built_so="$target_dir/$TARGET_TRIPLE/release/libwalkie_asr.so"
    if [[ ! -f "$built_so" ]]; then
        echo "ERROR: expected native library missing after build: $built_so" >&2
        exit 1
    fi

    mkdir -p "$JNILIBS_DIR"
    cp "$built_so" "$OUT_SO"
    chmod 644 "$OUT_SO"

    verify_so "$OUT_SO" "$llvm_readelf"
    ls -lh "$OUT_SO"
}

verify_pins_against_langs_rs

if (( DO_MODELS )); then
    prepare_model_asset "$FA_GZ_NAME" "$FA_GZ_SHA256" "$FA_GZ_GIT_BLOB"
    prepare_model_asset "$VAD_GZ_NAME" "$VAD_GZ_SHA256" "$VAD_GZ_GIT_BLOB"
    ls -lh "$ASSETS_DIR/$FA_GZ_NAME" "$ASSETS_DIR/$VAD_GZ_NAME"
fi

if (( DO_BUILD )); then
    build_native_library
fi

echo "done   : Walkie Android native Persian ASR artifacts are ready."
