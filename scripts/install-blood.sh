#!/usr/bin/env bash
# Install the pinned distribution in a fresh CI runner.
set -euo pipefail
case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) platform=macos-arm64; sha=67037f4b13d6e8eacfd9f320dac2a02f9f6fe393263bed06d02ba281db2d9ee1 ;;
  Linux-x86_64) platform=linux-x86_64; sha=6722f48ec0407017595c0539682077132385607710f1657e3766884a6483365b ;;
  *) exit 1 ;;
esac
dir=$(mktemp -d)
cd "$dir"
curl -fsSL --retry 3 "https://github.com/anomalyco/blood/releases/download/v0.0.28/blood-0.0.28-$platform.tar.gz" -o blood.tar.gz
echo "$sha  blood.tar.gz" | shasum -a 256 -c -
tar xzf blood.tar.gz
echo "$dir" >> "$GITHUB_PATH"
