#!/usr/bin/env bash
# Keep Cargo output isolated from other builds and editor sessions.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo fmt --check
mkdir -p target
work=$(mktemp -d "$PWD/target/check.XXXXXXXX")
cleanup() {
    rm -rf -- "$work"
    rmdir target 2>/dev/null || true
}
trap cleanup EXIT
export CARGO_TARGET_DIR="$work"
cargo test --locked "$@"
