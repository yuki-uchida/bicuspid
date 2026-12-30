#!/usr/bin/env bash
# Makes icon.icns and social-preview.png from their .svg files. Needs rsvg-convert (brew install librsvg).
set -euo pipefail
cd "$(dirname "$0")"
set=$(mktemp -d)/icon.iconset
mkdir "$set"
for size in 16 32 128 256 512; do
  rsvg-convert -w $size -h $size icon.svg -o "$set/icon_${size}x$size.png"
  rsvg-convert -w $((size * 2)) -h $((size * 2)) icon.svg -o "$set/icon_${size}x$size@2x.png"
done
iconutil -c icns "$set" -o icon.icns
rsvg-convert social-preview.svg -o social-preview.png
