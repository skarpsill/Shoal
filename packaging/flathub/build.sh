#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
packaging/flathub/prepare.sh
mkdir -p target/packages
id=app.shoal.Shoal
version=$(packaging/package-version.sh)
flatpak-builder --user --force-clean --repo=target/flatpak-repo target/flatpak-build "packaging/flathub/$id.yml"
flatpak build-bundle target/flatpak-repo "target/packages/Shoal-$version-x86_64.flatpak" "$id" master
