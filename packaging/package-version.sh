#!/usr/bin/env bash
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)

if [[ -n "${SHOAL_PACKAGE_VERSION:-}" ]]; then
    [[ "$SHOAL_PACKAGE_VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || {
        echo "Invalid SHOAL_PACKAGE_VERSION: $SHOAL_PACKAGE_VERSION" >&2
        exit 1
    }
    printf '%s\n' "$SHOAL_PACKAGE_VERSION"
    exit 0
fi

cargo_version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -n 1)
base=${cargo_version%%-*}
IFS=. read -r major minor _ <<< "$base"
series="$major.$minor"

if [[ "${GITHUB_REF_TYPE:-}" == "tag" && "${GITHUB_REF_NAME:-}" =~ ^v([0-9]+\.[0-9]+\.[0-9]+)$ ]]; then
    tag_version="${BASH_REMATCH[1]}"
    if [[ "$tag_version" != "$series".* ]]; then
        echo "Tag $GITHUB_REF_NAME does not match Cargo.toml series $series" >&2
        exit 1
    fi
    printf '%s\n' "$tag_version"
    exit 0
fi

if [[ -n "${SHOAL_BUILD_NUMBER:-}" ]]; then
    [[ "$SHOAL_BUILD_NUMBER" =~ ^[1-9][0-9]*$ ]] || {
        echo "Invalid SHOAL_BUILD_NUMBER: $SHOAL_BUILD_NUMBER" >&2
        exit 1
    }
    n=$SHOAL_BUILD_NUMBER
else
    counter="${SHOAL_PACKAGE_COUNTER:-$root/.package-build-number}"
    lock="${counter}.lock"
    if command -v flock >/dev/null 2>&1; then
        exec 9>"$lock"
        flock 9
    fi
    saved_series=""
    n=0
    if [[ -f "$counter" ]]; then
        read -r saved_series n < "$counter" || true
    fi
    if [[ "$saved_series" != "$series" || ! "$n" =~ ^[0-9]+$ ]]; then
        n=0
    fi
    n=$((n + 1))
    printf '%s %s\n' "$series" "$n" > "$counter"
fi

printf '%s.%s\n' "$series" "$n"
