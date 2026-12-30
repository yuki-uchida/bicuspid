#!/usr/bin/env bash
# Builds dist/Bicuspid-<version>.dmg with the app and, inside it, the CLI.
#
#   TARGETS          Rust targets to join in one app (default: this machine's)
#   SIGN_IDENTITY    "Developer ID Application: ..."; without it the app only
#                    runs on other Macs after a person allows it
#   NOTARY_PROFILE   a profile of `xcrun notarytool store-credentials`
set -euo pipefail
cd "$(dirname "$0")/.."
export MACOSX_DEPLOYMENT_TARGET=${MACOSX_DEPLOYMENT_TARGET:-13.0}
targets=${TARGETS:-$(rustc -vV | sed -n 's/^host: //p')}
identity=${SIGN_IDENTITY:--}
version=$(sed -nE '/^\[workspace.package\]/,/^$/ s/^version = "(.*)"/\1/p' Cargo.toml)
app=dist/Bicuspid.app
image=dist/Bicuspid-$version.dmg

rm -rf dist/Bicuspid.app dist/image "$image" "$image.sha256"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources/docs"
for target in $targets; do
  cargo build --release --locked --target "$target" -p bicuspid-app -p bicuspid-cli
done
for program in bicuspid-app bicuspid; do
  built=()
  for target in $targets; do built+=("target/$target/release/$program"); done
  lipo -create "${built[@]}" -output "$app/Contents/MacOS/$program"
done
sed -e "s/@VERSION@/$version/; s/@MINIMUM@/$MACOSX_DEPLOYMENT_TARGET/" \
  -e "s/@BUNDLE_ID@/${BUNDLE_ID:-io.github.yuki-uchida.bicuspid}/" \
  packaging/Info.plist >"$app/Contents/Info.plist"
plutil -lint -s "$app/Contents/Info.plist"
cp packaging/icon.icns LICENSE-MIT LICENSE-APACHE "$app/Contents/Resources/"
cp -R docs/*.md docs/rbac.yaml docs/images "$app/Contents/Resources/docs/"
python3 scripts/licenses.py "${targets%% *}" >"$app/Contents/Resources/THIRD-PARTY-LICENSES.txt"

options=(--force --sign "$identity")
[ "$identity" = - ] || options+=(--options runtime --timestamp)
codesign "${options[@]}" "$app/Contents/MacOS/bicuspid"
codesign "${options[@]}" "$app"
codesign --verify --deep --strict "$app"

mkdir dist/image
cp -R "$app" dist/image/
ln -s /Applications dist/image/Applications
# Left to itself, hdiutil now and then makes the image too small for its files.
size=$(($(du -Asm dist/image | cut -f1) + 50))
hdiutil create -volname Bicuspid -srcfolder dist/image -size "${size}m" -format UDZO "$image"
rm -rf dist/image
if [ "$identity" != - ]; then codesign --sign "$identity" --timestamp "$image"; fi
if [ -n "${NOTARY_PROFILE:-}" ]; then
  xcrun notarytool submit "$image" --keychain-profile "$NOTARY_PROFILE" --wait
  xcrun stapler staple "$image"
fi
(cd dist && shasum -a 256 "$(basename "$image")" >"$(basename "$image").sha256")
"$app/Contents/MacOS/bicuspid" --version
lipo -archs "$app/Contents/MacOS/bicuspid-app"
du -h "$image"
[ "$identity" != - ] || echo "注意: Developer ID で署名していません。配布には SIGN_IDENTITY と NOTARY_PROFILE が必要です。"
