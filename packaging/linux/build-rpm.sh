#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
out=$PWD/target/packages
mkdir -p "$out"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml)
version=${version/-beta./~beta.}
mkdir -p "$work"/{BUILD,BUILDROOT,SOURCES,SPECS,RPMS,SRPMS}
packaging/linux/install.sh "$work/stage/usr" "${1:-target/release/shoal}"
tar -C "$work/stage" -czf "$work/SOURCES/payload.tar.gz" usr
rpmbuild -bb --define "_topdir $work" --define "shoal_version $version" packaging/linux/shoal.spec
cp "$work"/RPMS/*/shoal-*.rpm "$out/"
