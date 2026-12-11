#!/usr/bin/env bash
# Commit Formula/trimtest.rb to a clone of the tap and push it. No other file in the tap is touched.
#   bash packaging/homebrew/publish.sh <SHA256SUMS> <version> <tap-clone>
set -euo pipefail

sums=$1 version=$2 tap=$3
here=$(cd "$(dirname "$0")" && pwd)

# Other projects push to the same tap, so start from its current head and try again if it moves under us.
for attempt in 1 2 3; do
  git -C "$tap" fetch --quiet origin
  git -C "$tap" reset --quiet --hard origin/HEAD
  mkdir -p "$tap/Formula"
  node "$here/build.mjs" "$sums" "$version" "$tap/Formula/trimtest.rb"
  git -C "$tap" add Formula/trimtest.rb
  if git -C "$tap" diff --cached --quiet; then
    echo "Formula/trimtest.rb is already up to date"
    exit 0
  fi
  git -C "$tap" commit --quiet -m "trimtest $version"
  if git -C "$tap" push --quiet origin HEAD; then exit 0; fi
  echo "push attempt $attempt failed"
done
echo "could not push to the tap" >&2
exit 1
