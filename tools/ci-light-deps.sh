#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# CI only: fetch just the source of the tinyasr engine.
#
# The tinyasr repository also holds every language model, so the full clone
# Cargo makes is about 3.2 GB: over a minute to download, and a build cache too
# big for GitHub to keep. This takes the same pinned commit without the models
# (about 2 MB) and points Cargo at it. The commit is read from Cargo.toml, so
# there is no second place to update.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
url="https://github.com/dkaraush/tinyasr"
rev="$(sed -n "s|^tinyasr = .*rev = \"\([0-9a-f]\{40\}\)\".*|\1|p" "$root/Cargo.toml")"
[[ -n "$rev" ]] || { echo "error: no pinned tinyasr commit in Cargo.toml" >&2; exit 1; }

dir="${1:?usage: ci-light-deps.sh <empty directory>}"
mkdir -p "$dir"
git init -q "$dir"
cd "$dir"
git sparse-checkout set --cone src include
git fetch -q --depth 1 --filter=blob:none "$url" "$rev"
git checkout -q FETCH_HEAD
[[ "$(git rev-parse HEAD)" == "$rev" ]] || { echo "error: got the wrong tinyasr commit" >&2; exit 1; }

# Cargo on Windows needs a drive path, not Git Bash's /d/a/...
path="$(cygpath -m "$PWD" 2>/dev/null || pwd)"
config="${CARGO_HOME:-$HOME/.cargo}/config.toml"
mkdir -p "$(dirname "$config")"
printf '\n[patch."%s"]\ntinyasr = { path = "%s" }\n' "$url" "$path" >> "$config"
echo "tinyasr $rev -> $path"
