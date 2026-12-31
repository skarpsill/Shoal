#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
stage=$work/Shoal.AppDir
id=app.shoal.Shoal
version=$(packaging/package-version.sh)
mkdir -p target/packages
packaging/linux/install.sh "$stage/usr" "${1:-target/release/shoal}"
# appimagetool looks for the legacy AppStream filename (.appdata.xml); keep
# the canonical .metainfo.xml installed by install.sh and provide a copy.
cp "$stage/usr/share/metainfo/$id.metainfo.xml" "$stage/usr/share/metainfo/$id.appdata.xml"
cp "$stage/usr/share/applications/$id.desktop" "$stage/"
cp "assets/icons/shoal-256.png" "$stage/$id.png"
ln -s usr/bin/shoal "$stage/AppRun"
if [[ -z ${APPIMAGETOOL:-} ]]; then
    APPIMAGETOOL=$work/appimagetool
    APPIMAGE_RUNTIME=$work/runtime
    curl -fsSL --connect-timeout 10 --max-time 45 --retry 2 --retry-max-time 75 https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage -o "$APPIMAGETOOL"
    curl -fsSL --connect-timeout 10 --max-time 45 --retry 2 --retry-max-time 75 https://github.com/AppImage/type2-runtime/releases/download/continuous/runtime-x86_64 -o "$APPIMAGE_RUNTIME"
    echo "e8c1169c4af66c3184d7ee110713d4be04befe671fa358e2c1591ee840553b03  $APPIMAGETOOL" | sha256sum -c -
    echo "617aa77314d57c8b8e4fae9c3f0b35af7b30d5529cb69e98f64f92510ed98a46  $APPIMAGE_RUNTIME" | sha256sum -c -
    chmod +x "$APPIMAGETOOL"
fi
out="target/packages/Shoal-$version-x86_64.AppImage"
# Validate metadata offline in CI (appstreamcli --no-net); appimagetool's
# online URL check fails for a private repository.
ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$APPIMAGETOOL" --no-appstream --runtime-file "${APPIMAGE_RUNTIME:?}" "$stage" "$out"
"$out" --appimage-extract-and-run --help
