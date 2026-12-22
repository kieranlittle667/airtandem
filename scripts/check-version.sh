#!/bin/bash
# Checks that the version in Cargo.toml has release notes and hasn't been released yet.
set -euo pipefail

version=$(grep -m1 '^version = ' Cargo.toml | tr -d '\r' | cut -d'"' -f2)
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "Cargo.toml has an odd version: $version" >&2; exit 1; }
notes="docs/release-notes/$version.md"
[[ -s $notes ]] || { echo "Write $notes first." >&2; exit 1; }
# Tags are made with releases, so this also finds a release. It fails if GitHub can't be reached.
tags=$(gh api --paginate "repos/$GITHUB_REPOSITORY/git/matching-refs/tags/v$version" --jq '.[].ref')
if grep -qxF "refs/tags/v$version" <<<"$tags"; then
    echo "v$version is already released. Raise the version in Cargo.toml." >&2
    exit 1
fi
echo "Ready to release $version."
