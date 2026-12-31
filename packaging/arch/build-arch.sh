#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
version=$(packaging/package-version.sh)
out=$PWD/target/packages
mkdir -p "$out"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp packaging/arch/PKGBUILD "$work/"
sed -i "s/^pkgver=.*/pkgver=$version/" "$work/PKGBUILD"
tar --exclude=codemap.md --transform="s,^,shoal-$version/," -czf "$work/shoal-$version.tar.gz" \
    Cargo.toml Cargo.lock build.rs LICENSE THIRD_PARTY_NOTICES.md assets src packaging/linux
cd "$work"
sum=$(sha256sum "shoal-$version.tar.gz" | cut -d' ' -f1)
sed -i "s/'SKIP'/'$sum'/" PKGBUILD
export PKGDEST="$out"
makepkg --clean --noconfirm "$@"
