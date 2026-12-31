#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
out=$PWD/target/packages
mkdir -p "$out"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml)
version=${version/-beta./~beta.}
arch=$(dpkg --print-architecture)
packaging/linux/install.sh "$work/pkg/usr" "${1:-target/release/shoal}"
# dpkg-shlibdeps can understate the glibc requirement of a foreign build.
# Reject executables that cannot run against the packaging host's libraries.
"$work/pkg/usr/bin/shoal" --help >/dev/null
mkdir -p "$work"/{debian,pkg/DEBIAN}
touch "$work/debian/control"
deps=$(cd "$work" && dpkg-shlibdeps -O -e"pkg/usr/bin/shoal" | sed -n 's/^shlibs:Depends=//p')
test -n "$deps"
cat >"$work/pkg/DEBIAN/control" <<CONTROL
Package: shoal
Version: $version
Architecture: $arch
Section: sound
Priority: optional
Maintainer: Shoal contributors <125770420+skarpsill@users.noreply.github.com>
Depends: $deps, libx11-6, libxkbcommon0, libwayland-client0, libgl1, libegl1
Recommends: pipewire-alsa | libasound2-plugins, fonts-noto-cjk
Description: Hi-fi player for local music collections
CONTROL
install -Dm644 LICENSE "$work/pkg/usr/share/doc/shoal/copyright"
dpkg-deb --root-owner-group --build "$work/pkg" "$out/shoal_${version}_${arch}.deb"
