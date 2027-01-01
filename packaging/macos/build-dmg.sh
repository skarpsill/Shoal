#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
export MACOSX_DEPLOYMENT_TARGET=12.0
case "${1:-}" in
    --release)
        : "${SHOAL_DEVELOPER_ID:?Developer ID Application identity required}"
        : "${SHOAL_NOTARY_PROFILE:?notarytool keychain profile required}"
        mode=release ;;
    '') mode=adhoc ;;
    *) echo 'Usage: build-dmg.sh [--release]' >&2; exit 2 ;;
esac
version=$(packaging/package-version.sh)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
app=$work/image/Shoal.app
resources=$app/Contents/Resources
exe=$app/Contents/MacOS/shoal
icons=$work/AppIcon.iconset
mkdir -p "$resources" "$app/Contents/MacOS" "$icons" target/packages
for arch in aarch64 x86_64; do
    cargo build --release --locked --target "$arch-apple-darwin"
done
lipo -create target/{aarch64,x86_64}-apple-darwin/release/shoal -output "$exe"
lipo "$exe" -verify_arch arm64 x86_64
lipo "$exe" -archs
display=$(packaging/package-version.sh --display)
sed "s/@VERSION@/$version/g; s/@BUILD@/$version/g; s/@DISPLAY_VERSION@/$display/g" packaging/macos/Info.plist >"$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"
for size in 16 32 128 256 512; do
    sips -z "$size" "$size" assets/icons/shoal-512.png --out "$icons/icon_${size}x$size.png" >/dev/null
    sips -z "$((size*2))" "$((size*2))" assets/icons/shoal-512.png --out "$icons/icon_${size}x$size@2x.png" >/dev/null
done
iconutil -c icns "$icons" -o "$resources/AppIcon.icns"
cp LICENSE THIRD_PARTY_NOTICES.md "$resources/"
dmg="target/packages/Shoal-$version-universal-$mode.dmg"
notarize() {
    xcrun notarytool submit "$1" --keychain-profile "$SHOAL_NOTARY_PROFILE" --wait
    xcrun stapler staple "$2"
    xcrun stapler validate "$2"
}
if [[ $mode == release ]]; then
    codesign --force --options runtime --timestamp --sign "$SHOAL_DEVELOPER_ID" --entitlements packaging/macos/entitlements.plist "$app"
    ditto -c -k --keepParent "$app" "$work/app.zip"
    notarize "$work/app.zip" "$app"
    spctl --assess --type execute --verbose "$app"
else
    codesign --force --sign - "$app"
fi
codesign --verify --strict --verbose "$app"
"$exe" --help
ln -s /Applications "$work/image/Applications"
hdiutil create -ov -volname Shoal -srcfolder "$work/image" -format UDZO "$dmg"
if [[ $mode == release ]]; then
    codesign --timestamp --sign "$SHOAL_DEVELOPER_ID" "$dmg"
    notarize "$dmg" "$dmg"
fi
hdiutil verify "$dmg"
shasum -a 256 "$dmg"
