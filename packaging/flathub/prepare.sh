#!/usr/bin/env bash
# Run from a checkout with Cargo.lock dependencies already fetched.
set -euo pipefail
cd "$(dirname "$0")/../.."
dest=$PWD/target/flatpak-source
mkdir -p "$dest"
cp Cargo.toml Cargo.lock build.rs LICENSE THIRD_PARTY_NOTICES.md "$dest/"
tar --exclude=codemap.md -cf - assets src packaging/linux | tar -xf - -C "$dest"
# Omit the optional Windows SDK bindings from the offline source set.
sed -i 's/^asio = .*/asio = []/' "$dest/Cargo.toml"
(cd "$dest" && cargo tree --offline --target x86_64-unknown-linux-gnu >/dev/null)
if [[ -n ${FLATPAK_CARGO_GENERATOR:-} ]]; then
    python3 "$FLATPAK_CARGO_GENERATOR" "$dest/Cargo.lock" -o packaging/flathub/cargo-sources.json
fi
# Cargo 1.100 prefers config.toml; the generator still emits cargo/config.
sed -i 's/"dest-filename": "config"/"dest-filename": "config.toml"/g' packaging/flathub/cargo-sources.json
