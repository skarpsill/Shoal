#!/usr/bin/env bash
set -euo pipefail
prefix=${1:?destination prefix required}
binary=${2:-target/release/shoal}
id=app.shoal.Shoal
install -Dm755 "$binary" "$prefix/bin/shoal"
install -Dm644 "packaging/linux/$id.desktop" "$prefix/share/applications/$id.desktop"
install -Dm644 "packaging/linux/$id.metainfo.xml" "$prefix/share/metainfo/$id.metainfo.xml"
for size in 32 64 128 256 512; do
    install -Dm644 "assets/icons/shoal-$size.png" "$prefix/share/icons/hicolor/${size}x$size/apps/$id.png"
done
install -Dm644 assets/icons/shoal.svg "$prefix/share/icons/hicolor/scalable/apps/$id.svg"
install -Dm644 -t "$prefix/share/licenses/shoal" LICENSE THIRD_PARTY_NOTICES.md
