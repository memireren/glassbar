#!/usr/bin/env bash
# Tells installed copies of GlassBar that a new version exists.
#
# The source repo is private, so the app cannot ask GitHub about releases.
# Instead it reads one small file from an unlisted gist. This script writes
# the version from src-tauri/Cargo.toml into that file.
#
# Run it AFTER the release build on GitHub has finished, so nobody is told
# about a version whose installer is not there yet.
#
# The gist is replaced with a single fresh commit each time: no history
# builds up, and the commit carries the noreply address, not a real email.

set -euo pipefail

GIST="git@gist.github.com:791716722a29bef321b0ef58b7c94351.git"
FILE="glassbar-latest.json"

# gist.github.com presents the same host key as github.com. Checking it
# against the github.com entry avoids trusting a new host blindly.
export GIT_SSH_COMMAND="ssh -o BatchMode=yes -o ConnectTimeout=15 -o HostKeyAlias=github.com"

root="$(cd "$(dirname "$0")/.." && pwd)"
version="$(grep -m1 '^version' "$root/src-tauri/Cargo.toml" | sed -E 's/.*"(.*)".*/\1/')"
branch="$(git ls-remote --symref "$GIST" HEAD | awk '/^ref:/ { sub("refs/heads/", "", $2); print $2 }')"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

git init -q "$tmp"
cd "$tmp"
git checkout -q -b "$branch"
printf '{\n  "version": "%s"\n}\n' "$version" > "$FILE"
git add "$FILE"
git -c user.name=memireren -c user.email=memireren@users.noreply.github.com \
  commit -q -m "GlassBar $version"
git push -q -f "$GIST" "$branch"

echo "Published version $version to the update gist."
