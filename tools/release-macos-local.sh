#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Walkie — build, test, package, and upload macOS ARM64 release assets locally.
#
# Avoids GitHub Actions' macos-latest queue/capacity outages while keeping
# Windows x64 builds automated in .github/workflows/release.yml.
#
# Usage:
#   bash tools/release-macos-local.sh <tag> [--dry-run] [--replace] [--draft-only]
#
# Examples:
#   bash tools/release-macos-local.sh v0.3.5
#   bash tools/release-macos-local.sh v0.3.5 --dry-run
#   bash tools/release-macos-local.sh v0.3.5 --replace

set -euo pipefail

usage() {
    cat >&2 <<'EOF'
Usage: bash tools/release-macos-local.sh <tag> [--dry-run] [--replace] [--draft-only]

Options:
  --dry-run     Build, test, verify, and print SHA-256 without touching GitHub
  --replace     Allow overwriting assets on an already-published GitHub Release
  --draft-only  Keep the GitHub Release as a draft even if Windows ZIP is present
EOF
    exit 2
}

TAG=""
DRY_RUN=0
REPLACE=0
DRAFT_ONLY=0

for arg in "$@"; do
    case "$arg" in
        --dry-run)    DRY_RUN=1 ;;
        --replace)    REPLACE=1 ;;
        --draft-only) DRAFT_ONLY=1 ;;
        -h|--help)    usage ;;
        -*)           echo "ERROR: unknown option: $arg" >&2; usage ;;
        *)
            if [[ -n "$TAG" ]]; then
                echo "ERROR: unexpected extra argument: $arg" >&2
                usage
            fi
            TAG="$arg"
            ;;
    esac
done

[[ -n "$TAG" ]] || usage
[[ "$TAG" =~ ^v[0-9] ]] || { echo "ERROR: tag must look like vX.Y.Z (got '$TAG')" >&2; exit 1; }

if [[ "$(uname -s)" != "Darwin" || "$(uname -m)" != "arm64" ]]; then
    echo "ERROR: this script must run on Apple Silicon macOS (got $(uname -s)/$(uname -m))" >&2
    exit 1
fi

for cmd in git cargo otool shasum; do
    command -v "$cmd" >/dev/null 2>&1 || { echo "ERROR: required command '$cmd' not found" >&2; exit 1; }
done
if [[ "$DRY_RUN" != "1" ]]; then
    command -v gh >/dev/null 2>&1 || { echo "ERROR: required command 'gh' not found" >&2; exit 1; }
    command -v jq >/dev/null 2>&1 || { echo "ERROR: required command 'jq' not found" >&2; exit 1; }
    gh auth status >/dev/null 2>&1 || { echo "ERROR: gh is not authenticated; run 'gh auth login'" >&2; exit 1; }
fi

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$REPO_ROOT"

git rev-parse --verify "refs/tags/$TAG^{commit}" >/dev/null 2>&1 || {
    echo "ERROR: git tag '$TAG' does not exist locally (run 'git fetch --tags' or create the tag first)" >&2
    exit 1
}

TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/walkie-release-${TAG}.XXXXXX")"
WORKTREE="$TMP_DIR/src"
cleanup() {
    git -C "$REPO_ROOT" worktree remove --force "$WORKTREE" >/dev/null 2>&1 || true
    rm -rf "$TMP_DIR"
}
trap cleanup EXIT

echo "=== Walkie local macOS ARM64 release ($TAG) ==="
echo "source : exporting clean worktree at tag $TAG"
git worktree add --detach --quiet "$WORKTREE" "refs/tags/$TAG"

# Mirror release.yml's verify job so tag, manifests, and notes always agree.
VERSION="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$WORKTREE/Cargo.toml" | head -1)"
[[ "$TAG" == "v$VERSION" ]] || { echo "ERROR: tag $TAG does not match Cargo.toml $VERSION" >&2; exit 1; }
grep -qF "<string>$VERSION</string>" "$WORKTREE/macos/Info.plist" || { echo "ERROR: macos/Info.plist is not $VERSION" >&2; exit 1; }
grep -qF "\"$VERSION\\0\"" "$WORKTREE/res/walkie.rc" || { echo "ERROR: res/walkie.rc is not $VERSION" >&2; exit 1; }
NOTES_FILE="$WORKTREE/release-notes/$TAG.md"
[[ -s "$NOTES_FILE" ]] || { echo "ERROR: release-notes/$TAG.md is missing or empty" >&2; exit 1; }
echo "verify : tag $TAG matches Cargo.toml, Info.plist, walkie.rc, and release notes"

export MACOSX_DEPLOYMENT_TARGET="13.0"

# Reuse repo target dir when bundle-macos.sh supports CARGO_TARGET_DIR; otherwise build in worktree.
if grep -q "CARGO_TARGET_DIR" "$WORKTREE/tools/bundle-macos.sh"; then
    export CARGO_TARGET_DIR="$REPO_ROOT/target"
    TARGET_BIN="$CARGO_TARGET_DIR/release/Walkie"
else
    TARGET_BIN="$WORKTREE/target/release/Walkie"
fi

# Match bundle-macos.sh's rustflags so cargo test and cargo build share compiled crates.
SEP=$'\x1f'
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=/build${SEP}--remap-path-prefix=$WORKTREE=/build/walkie"

echo "test   : cargo test --release --lib"
(cd "$WORKTREE" && cargo test --release --lib)

echo "check  : verifying single objc2 version in dependency graph"
if (cd "$WORKTREE" && cargo tree -d --target aarch64-apple-darwin | grep -E '^objc2'); then
    echo "ERROR: duplicate objc2 version found in dependency graph" >&2
    exit 1
fi

echo "bundle : building & packaging macOS ARM64 (.app, .zip, .dmg) with ad-hoc signing"
# Force ad-hoc signing unless APPLE_SIGNING_IDENTITY is explicitly set for Developer ID signing,
# so a personal local dev certificate ("Walkie Local Dev") is never baked into a public release.
(
    cd "$WORKTREE"
    AD_HOC_SIGN=1 \
    LOCAL_SIGNING_IDENTITY="__disabled_for_public_release__" \
    VERSION="$TAG" \
    MODELS_DIR="$REPO_ROOT/models" \
    bash "$WORKTREE/tools/bundle-macos.sh"
)

echo "check  : verifying minos 13.0 in release binary"
otool -l "$TARGET_BIN" | grep -A3 LC_BUILD_VERSION
otool -l "$TARGET_BIN" | grep -q "minos 13.0" || { echo "ERROR: release binary does not target minos 13.0" >&2; exit 1; }

DMG_NAME="Walkie-${TAG}-macos-arm64.dmg"
ZIP_NAME="Walkie-${TAG}-macos-arm64.zip"
WIN_NAME="Walkie-${TAG}-windows-x64.zip"

mkdir -p "$REPO_ROOT/dist"
cp -f "$WORKTREE/dist/$DMG_NAME" "$REPO_ROOT/dist/$DMG_NAME"
cp -f "$WORKTREE/dist/$ZIP_NAME" "$REPO_ROOT/dist/$ZIP_NAME"

DMG_PATH="$REPO_ROOT/dist/$DMG_NAME"
ZIP_PATH="$REPO_ROOT/dist/$ZIP_NAME"

SUMS_NEW="$TMP_DIR/SHA256SUMS.new"
(
    cd "$REPO_ROOT/dist"
    shasum -a 256 "$DMG_NAME" "$ZIP_NAME"
) > "$SUMS_NEW"

echo "sha256 :"
cat "$SUMS_NEW"

if [[ "$DRY_RUN" == "1" ]]; then
    echo "=== Dry run complete (nothing uploaded to GitHub) ==="
    ls -lh "$DMG_PATH" "$ZIP_PATH"
    exit 0
fi

REPO="$(gh repo view --json nameWithOwner -q .nameWithOwner)"
echo "github : target repo $REPO, tag $TAG"

RELEASE_JSON="$TMP_DIR/release.json"
if gh release view "$TAG" -R "$REPO" --json isDraft,assets > "$RELEASE_JSON" 2>/dev/null; then
    IS_DRAFT="$(jq -r '.isDraft' "$RELEASE_JSON")"
    if [[ "$IS_DRAFT" != "true" && "$REPLACE" != "1" ]]; then
        echo "ERROR: $TAG is already published on GitHub; pass --replace to overwrite macOS assets" >&2
        exit 1
    fi

    # Preserve existing non-macOS hashes (e.g. Windows x64 ZIP) when updating SHA256SUMS.txt.
    SUMS_MERGED="$TMP_DIR/SHA256SUMS.txt"
    SUMS_EXISTING="$TMP_DIR/SHA256SUMS.existing"
    if gh release download "$TAG" -R "$REPO" -p SHA256SUMS.txt -O "$SUMS_EXISTING" >/dev/null 2>&1; then
        grep -vF "  $DMG_NAME" "$SUMS_EXISTING" | grep -vF "  $ZIP_NAME" > "$SUMS_MERGED" || true
    else
        : > "$SUMS_MERGED"
    fi
    cat "$SUMS_NEW" >> "$SUMS_MERGED"
    LC_ALL=C sort -u -k2,2 "$SUMS_MERGED" -o "$SUMS_MERGED"

    echo "upload : uploading macOS assets and updated SHA256SUMS.txt to $TAG"
    gh release upload "$TAG" -R "$REPO" "$DMG_PATH" "$ZIP_PATH" "$SUMS_MERGED" --clobber

    FRESH_JSON="$(gh release view "$TAG" -R "$REPO" --json isDraft,assets)"
    IS_DRAFT="$(jq -r '.isDraft' <<< "$FRESH_JSON")"
    HAS_WIN="$(jq -r --arg w "$WIN_NAME" '[.assets[].name] | index($w) != null' <<< "$FRESH_JSON")"
    if [[ "$IS_DRAFT" == "true" ]]; then
        if [[ "$HAS_WIN" == "true" && "$DRAFT_ONLY" != "1" ]]; then
            echo "publish: Windows ZIP is already present — publishing release $TAG"
            gh release edit "$TAG" -R "$REPO" --draft=false --notes-file "$NOTES_FILE"
        else
            echo "draft  : macOS assets uploaded; keeping $TAG as draft until Windows ZIP is attached"
        fi
    else
        echo "updated: replaced macOS assets on published release $TAG"
    fi
else
    SUMS_MERGED="$TMP_DIR/SHA256SUMS.txt"
    LC_ALL=C sort -u -k2,2 "$SUMS_NEW" > "$SUMS_MERGED"

    echo "create : creating draft release $TAG with macOS assets (Windows job will attach & publish)"
    gh release create "$TAG" -R "$REPO" \
        "$DMG_PATH" "$ZIP_PATH" "$SUMS_MERGED" \
        --draft \
        --title "Walkie $TAG" \
        --notes-file "$NOTES_FILE"
fi

echo "=== Done ==="
gh release view "$TAG" -R "$REPO" --json url,isDraft,assets --jq '{url, isDraft, assets: [.assets[].name]}'
