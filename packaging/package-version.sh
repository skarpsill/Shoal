#!/usr/bin/env bash
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "Invalid package version" >&2; exit 1; }
display=$version
if [[ "$version" == 0.* ]]; then display+=b; fi
if [[ "${GITHUB_REF_TYPE:-}" == tag && "${GITHUB_REF_NAME:-}" != "v$display" ]]; then
    echo "Expected tag v$display" >&2
    exit 1
fi
if [[ "${1:-}" == --display ]]; then
    printf '%s\n' "$display"
else
    printf '%s\n' "$version"
fi
